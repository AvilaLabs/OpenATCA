//! Two radars' Mode 3/A codes on one radar-only track disagree (RULESET E7). Core (pure).
//!
//! A radar-only track has no address, so nothing in the association says that two real aircraft
//! have been joined into one track. Each aircraft has its own discrete Mode 3/A code, and two
//! radars that each report a stable, different discrete code for plots applied to one track are
//! seeing two aircraft (or one aircraft whose code one radar reads wrongly). This module only
//! notices that and says so; it never moves a plot, a gate or a position, and it reads no scoring
//! label.
//!
//! **Raised** when two different radars each have a run of at least [`CODE_RUN_PLOTS`]
//! consecutive plots applied to the track, every one of them with the same valid discrete code,
//! the two codes differ, and the two runs overlap in time (each starts no later than the other
//! ends). A plot of a radar with no code, a garbled or unvalidated code (the decoder gives those
//! no code), a non-discrete code (the last two digits 00, which includes 1200, JO 7110.66H
//! Appendix C 2.e as in `oa-flight`'s `code_is_discrete`) or a code outside 0o7777 breaks that
//! radar's run. A code change reaches every radar within a scan, and a radar's run restarts at
//! its first plot with the new code, so with radars of one scan period a real change never
//! leaves two stable different codes. With a faster radar beside a slower one the faster radar's
//! third new plot can come before the slower radar's first, and the flag can show for a few
//! seconds until the slower radar reports the new code.
//!
//! **Cleared** when [`CODE_CLEAR_PLOTS`] consecutive plots applied to the track find no such pair
//! (the codes agree again, or one run broke), or at once when fewer than two radars have given the
//! track a coded plot in the last [`RADAR_DISAGREE_SCANS`] of their scans (a radar that stopped
//! reporting).
//!
//! **What this cannot see.** Two aircraft that squawk the same code (all VFR traffic at 1200 is
//! one code, and 1200 is never counted), aircraft with no code or only a garbled code, and two
//! aircraft that no two radars see with a code each (a pair seen by one radar). It does not use
//! altitude, so it cannot tell two aircraft apart that squawk different codes at different
//! altitudes unless both of them have plots applied to this one track. It is not an identity
//! decision: a raised flag means "this track may be two aircraft", and no flag does not mean
//! "one aircraft".
//!
//! Storage is fixed: [`CODE_RADAR_SLOTS`] radars per track. A fifth radar takes the place of the
//! radar silent longest and the loss is reported to the caller, so a miss is counted, not silent.

use crate::core::fusion_params::RADAR_DISAGREE_SCANS;

/// Plots in a row from one radar with one valid discrete code that make its code stable.
pub const CODE_RUN_PLOTS: u8 = 3;
/// Plots in a row applied to the track without a disagreeing pair that clear a raised flag.
pub const CODE_CLEAR_PLOTS: u8 = 3;
/// Radars remembered per track.
pub const CODE_RADAR_SLOTS: usize = 4;
/// The largest Mode 3/A code, octal 7777.
const CODE_MAX: u16 = 0o7777;
/// The marker of a slot not in use.
const FREE_RADAR: u16 = u16::MAX;
/// The scans of a radar's silence after which its code is no longer evidence.
pub const CODE_SILENT_SCANS: i64 = RADAR_DISAGREE_SCANS;

/// A discrete Mode 3/A code: within 0o7777 and not ending in 00 (so 1200, 7500, 7600, 7700 and
/// 0000 are not discrete). The reserved sub-ranges that `oa-flight` also bars (for example
/// 1201 to 1277) count as discrete here.
pub fn code_is_discrete(code: u16) -> bool {
    code <= CODE_MAX && code & 0o77 != 0
}

/// What an observation did to the track's flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeEdge {
    /// The flag is as it was.
    Same,
    /// The flag is now raised.
    Raised,
    /// The flag is now cleared.
    Cleared,
}

/// The result of one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeObs {
    pub edge: CodeEdge,
    /// A radar's slot was taken over because all [`CODE_RADAR_SLOTS`] were in use.
    pub evicted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RadarRun {
    radar: u16,
    code: u16,
    run: u8,
    /// Time of the first plot of the run, ns.
    start_ns: i64,
    /// Time of the radar's newest plot applied to the track, ns.
    last_ns: i64,
    /// Silence after which the slot is dropped, ns.
    hold_ns: i64,
}

const FREE_RUN: RadarRun = RadarRun {
    radar: FREE_RADAR,
    code: 0,
    run: 0,
    start_ns: 0,
    last_ns: 0,
    hold_ns: 0,
};

/// One track's code runs and flag state. Plain data, fixed size (A7.2: cold, per track).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackCodes {
    slots: [RadarRun; CODE_RADAR_SLOTS],
    active: bool,
    calm: u8,
}

impl Default for TrackCodes {
    fn default() -> Self {
        Self::new()
    }
}

impl TrackCodes {
    pub const fn new() -> Self {
        TrackCodes {
            slots: [FREE_RUN; CODE_RADAR_SLOTS],
            active: false,
            calm: 0,
        }
    }

    /// Whether the flag is raised.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Radars with a slot in use.
    pub fn radars_held(&self) -> usize {
        self.slots.iter().filter(|s| s.radar != FREE_RADAR).count()
    }

    /// Notes a plot of `radar` at `t_ns` applied to the track. `code` is the plot's Mode 3/A code
    /// or `None` when it has none (the decoder leaves a garbled or unvalidated code out).
    /// `hold_ns` is how long that radar may be silent before its code stops counting: the
    /// caller gives [`CODE_SILENT_SCANS`] of the radar's scans. Plots arrive in time order for
    /// one radar; an older one than the radar's newest is ignored.
    pub fn observe(&mut self, radar: u16, code: Option<u16>, t_ns: i64, hold_ns: i64) -> CodeObs {
        let mut evicted = false;
        let usable = code.filter(|c| code_is_discrete(*c));
        let own = self.slots.iter().position(|s| s.radar == radar);
        match (own, usable) {
            (Some(i), _) => {
                if let Some(s) = self.slots.get_mut(i) {
                    if t_ns >= s.last_ns {
                        match usable {
                            Some(c) if s.run > 0 && s.code == c => {
                                s.run = s.run.saturating_add(1);
                            }
                            Some(c) => {
                                s.code = c;
                                s.run = 1;
                                s.start_ns = t_ns;
                            }
                            None => {
                                s.run = 0;
                                s.start_ns = t_ns;
                            }
                        }
                        s.last_ns = t_ns;
                        s.hold_ns = hold_ns;
                    }
                }
            }
            (None, Some(c)) if radar != FREE_RADAR => {
                let at = match self.slots.iter().position(|s| s.radar == FREE_RADAR) {
                    Some(i) => Some(i),
                    None => {
                        // The radar silent longest goes (the lowest radar on a tie).
                        evicted = true;
                        self.slots
                            .iter()
                            .enumerate()
                            .fold(None::<(usize, i64, u16)>, |best, (i, s)| match best {
                                Some((_, t, r)) if (t, r) <= (s.last_ns, s.radar) => best,
                                _ => Some((i, s.last_ns, s.radar)),
                            })
                            .map(|(i, _, _)| i)
                    }
                };
                if let Some(s) = at.and_then(|i| self.slots.get_mut(i)) {
                    *s = RadarRun {
                        radar,
                        code: c,
                        run: 1,
                        start_ns: t_ns,
                        last_ns: t_ns,
                        hold_ns,
                    };
                }
            }
            (None, _) => {}
        }
        // A radar silent for more than its allowance no longer speaks for the track.
        for s in &mut self.slots {
            if s.radar != FREE_RADAR && t_ns.saturating_sub(s.last_ns) > s.hold_ns {
                *s = FREE_RUN;
            }
        }
        let edge = self.judge();
        CodeObs { edge, evicted }
    }

    fn judge(&mut self) -> CodeEdge {
        let mut conflict = false;
        for (i, a) in self.slots.iter().enumerate() {
            for b in self.slots.iter().skip(i + 1) {
                conflict |= a.radar != FREE_RADAR
                    && b.radar != FREE_RADAR
                    && a.run >= CODE_RUN_PLOTS
                    && b.run >= CODE_RUN_PLOTS
                    && a.code != b.code
                    && a.start_ns <= b.last_ns
                    && b.start_ns <= a.last_ns;
            }
        }
        if conflict {
            self.calm = 0;
            if self.active {
                return CodeEdge::Same;
            }
            self.active = true;
            return CodeEdge::Raised;
        }
        if !self.active {
            return CodeEdge::Same;
        }
        self.calm = self.calm.saturating_add(1);
        if self.radars_held() < 2 || self.calm >= CODE_CLEAR_PLOTS {
            self.active = false;
            self.calm = 0;
            return CodeEdge::Cleared;
        }
        CodeEdge::Same
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const SCAN: i64 = 12_000_000_000;
    const HOLD: i64 = CODE_SILENT_SCANS * SCAN;

    fn plot(c: &mut TrackCodes, radar: u16, code: Option<u16>, scan: i64) -> CodeEdge {
        // Radar 1 plots on the scan, radar 2 half a scan later.
        let t = scan * SCAN + i64::from(radar) * SCAN / 2;
        c.observe(radar, code, t, HOLD).edge
    }

    // REQ: OA-TRK-325
    #[test]
    fn discrete_codes_are_the_ones_not_ending_in_00() {
        for c in [
            0o0001u16,
            0o1201,
            0o2000 + 1,
            0o4321,
            0o7777,
            0o7701,
            0o0077,
        ] {
            assert!(code_is_discrete(c), "{c:o}");
        }
        for c in [
            0u16, 0o0100, 0o1000, 0o1200, 0o4400, 0o7500, 0o7600, 0o7700, 0o7000, 0o1300,
        ] {
            assert!(!code_is_discrete(c), "{c:o}");
        }
        // Outside 12 bits, and the absent marker, are never discrete.
        assert!(!code_is_discrete(0o10001));
        assert!(!code_is_discrete(u16::MAX));
    }

    // REQ: OA-TRK-325
    #[test]
    fn raised_on_the_third_plot_of_the_second_radar_and_not_the_second() {
        let mut c = TrackCodes::new();
        for s in 0..3 {
            assert_eq!(plot(&mut c, 1, Some(0o4321), s), CodeEdge::Same);
        }
        assert_eq!(plot(&mut c, 2, Some(0o2345), 0), CodeEdge::Same);
        assert_eq!(plot(&mut c, 2, Some(0o2345), 1), CodeEdge::Same);
        assert!(!c.is_active());
        assert_eq!(plot(&mut c, 2, Some(0o2345), 2), CodeEdge::Raised);
        assert!(c.is_active());
        // It stays raised, reported once.
        assert_eq!(plot(&mut c, 1, Some(0o4321), 3), CodeEdge::Same);
        assert!(c.is_active());
    }

    // REQ: OA-TRK-325
    #[test]
    fn a_plot_without_a_usable_code_breaks_the_run() {
        for bad in [None, Some(0o1200u16), Some(0o7700), Some(0o10001), Some(0)] {
            let mut c = TrackCodes::new();
            // Radar 1 keeps its code; radar 2's third plot is unusable.
            for s in 0..6 {
                plot(&mut c, 1, Some(0o4321), s);
                let code = if s == 2 { bad } else { Some(0o2345) };
                let edge = plot(&mut c, 2, code, s);
                // Scans 0 and 1: two plots, not three. Scan 2: broken. Scans 3, 4: runs of 1, 2.
                // Scan 5: the third plot of the new run.
                let expected = if s == 5 {
                    CodeEdge::Raised
                } else {
                    CodeEdge::Same
                };
                assert_eq!(edge, expected, "{bad:?} scan {s}");
            }
            assert!(c.is_active(), "{bad:?}");
        }
    }

    // REQ: OA-TRK-325
    #[test]
    fn equal_codes_and_1200_never_raise() {
        let mut c = TrackCodes::new();
        for s in 0..6 {
            assert_eq!(plot(&mut c, 1, Some(0o4321), s), CodeEdge::Same);
            assert_eq!(plot(&mut c, 2, Some(0o4321), s), CodeEdge::Same);
        }
        let mut c = TrackCodes::new();
        for s in 0..6 {
            plot(&mut c, 1, Some(0o1200), s);
            plot(&mut c, 2, Some(0o1200), s);
            plot(&mut c, 2, Some(0o4321), s);
        }
        assert!(!c.is_active());
        assert_eq!(c.radars_held(), 1);
    }

    // REQ: OA-TRK-325
    #[test]
    fn a_code_change_seen_by_both_radars_within_a_scan_never_raises() {
        for lag in [0i64, 1, 5_999_999_999, 6_000_000_000, 11_999_999_999] {
            let mut c = TrackCodes::new();
            let mut raised = false;
            for s in 0..40i64 {
                // Radar 1 changes at scan 10; radar 2 sees it `lag` ns later.
                for (radar, shift) in [(1u16, 0i64), (2, SCAN / 2 + lag)] {
                    let t = s * SCAN + shift;
                    let code = if t >= 10 * SCAN { 0o2345 } else { 0o4321 };
                    raised |= c.observe(radar, Some(code), t, HOLD).edge == CodeEdge::Raised;
                }
            }
            assert!(!raised, "lag {lag}");
        }
    }

    // REQ: OA-TRK-325
    #[test]
    fn clears_on_the_third_plot_of_agreement_and_not_the_second() {
        let mut c = TrackCodes::new();
        for s in 0..3 {
            plot(&mut c, 1, Some(0o4321), s);
            plot(&mut c, 2, Some(0o2345), s);
        }
        assert!(c.is_active());
        // Radar 2 now reports radar 1's code: its run restarts, so the pair stops disagreeing.
        assert_eq!(plot(&mut c, 2, Some(0o4321), 3), CodeEdge::Same);
        assert_eq!(plot(&mut c, 1, Some(0o4321), 4), CodeEdge::Same);
        assert!(c.is_active());
        assert_eq!(plot(&mut c, 2, Some(0o4321), 4), CodeEdge::Cleared);
        assert!(!c.is_active());
    }

    // REQ: OA-TRK-325
    #[test]
    fn a_return_of_the_disagreement_restarts_the_clearing_count() {
        let mut c = TrackCodes::new();
        for s in 0..3 {
            plot(&mut c, 1, Some(0o4321), s);
            plot(&mut c, 2, Some(0o2345), s);
        }
        assert!(c.is_active());
        // Radar 2 loses its code for two plots (calm 1 and 2, with radar 1 plotting alongside
        // would count more, so radar 1 is silent here but still within its allowance).
        assert_eq!(plot(&mut c, 2, None, 3), CodeEdge::Same);
        assert_eq!(plot(&mut c, 2, None, 4), CodeEdge::Same);
        // Radar 2 gets the same code back for three plots: the pair disagrees again, and the
        // count is back to zero. Radar 1 plots in step so that it is not silent.
        for s in 5..8 {
            plot(&mut c, 1, Some(0o4321), s);
            plot(&mut c, 2, Some(0o2345), s);
        }
        assert!(c.is_active());
        // Two calm plots do not clear it, the third does.
        assert_eq!(plot(&mut c, 2, None, 8), CodeEdge::Same);
        assert_eq!(plot(&mut c, 2, None, 9), CodeEdge::Same);
        assert!(c.is_active());
        assert_eq!(plot(&mut c, 2, None, 10), CodeEdge::Cleared);
    }

    // REQ: OA-TRK-325
    #[test]
    fn clears_when_a_radar_has_been_silent_for_more_than_the_allowed_scans() {
        let mut c = TrackCodes::new();
        for s in 0..3 {
            plot(&mut c, 1, Some(0o4321), s);
            plot(&mut c, 2, Some(0o2345), s);
        }
        assert!(c.is_active());
        let last2 = 2 * SCAN + SCAN;
        // Radar 1 keeps reporting; radar 2 is silent. At exactly the allowance it still counts.
        let at = |t: i64| t;
        assert_eq!(
            c.observe(1, Some(0o4321), at(last2 + HOLD), HOLD).edge,
            CodeEdge::Same
        );
        assert!(c.is_active());
        // One nanosecond more and radar 2 no longer speaks for the track: cleared at once.
        assert_eq!(
            c.observe(1, Some(0o4321), at(last2 + HOLD + 1), HOLD).edge,
            CodeEdge::Cleared
        );
        assert!(!c.is_active());
        assert_eq!(c.radars_held(), 1);
    }

    // REQ: OA-TRK-325
    #[test]
    fn runs_that_do_not_overlap_in_time_do_not_raise() {
        let long = 100 * SCAN;
        // Radar 2's run lasts from 0 to 2 scans. Radar 1's run starts the instant after: apart.
        let mut c = TrackCodes::new();
        for s in 0..3 {
            c.observe(2, Some(0o2345), s * SCAN, long);
        }
        for k in 1..4 {
            let e = c.observe(1, Some(0o4321), 2 * SCAN + k, long).edge;
            assert_eq!(e, CodeEdge::Same, "start one ns after the end, plot {k}");
        }
        assert!(!c.is_active());
        // Starting at the instant radar 2's run ends they touch, and that is overlap.
        let mut c = TrackCodes::new();
        for s in 0..3 {
            c.observe(2, Some(0o2345), s * SCAN, long);
        }
        for k in 0..2 {
            assert_eq!(
                c.observe(1, Some(0o4321), 2 * SCAN + k, long).edge,
                CodeEdge::Same
            );
        }
        assert_eq!(
            c.observe(1, Some(0o4321), 2 * SCAN + 2, long).edge,
            CodeEdge::Raised
        );
        // Radar 1's run ending before radar 2's starts: apart the other way.
        let mut c = TrackCodes::new();
        for s in 0..3 {
            c.observe(1, Some(0o4321), s * SCAN, long);
        }
        for k in 1..4 {
            let e = c.observe(2, Some(0o2345), 2 * SCAN + k * 5, long).edge;
            assert_eq!(e, CodeEdge::Same);
        }
    }

    // REQ: OA-TRK-325
    #[test]
    fn a_fifth_radar_takes_the_slot_of_the_one_silent_longest_and_says_so() {
        let mut c = TrackCodes::new();
        let long = 100 * SCAN;
        for (i, radar) in [10u16, 11, 12, 13].into_iter().enumerate() {
            let o = c.observe(radar, Some(0o4321), i as i64 * SCAN, long);
            assert!(!o.evicted);
        }
        assert_eq!(c.radars_held(), 4);
        let o = c.observe(14, Some(0o4321), 5 * SCAN, long);
        assert!(o.evicted);
        assert_eq!(c.radars_held(), 4);
        // Radar 10 (the oldest) is gone; its next plot takes a slot back and evicts the next.
        let o = c.observe(10, Some(0o4321), 6 * SCAN, long);
        assert!(o.evicted);
        // An unusable plot of a radar with no slot takes none.
        let o = c.observe(20, None, 7 * SCAN, long);
        assert!(!o.evicted);
        assert_eq!(c.radars_held(), 4);
    }
}
