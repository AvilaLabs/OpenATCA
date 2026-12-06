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
//! the two codes differ, and the two runs overlap in time for at least the sum of the two
//! radars' scan periods (one full scan of the slower radar and one of the faster as the margin:
//! a real code change reaches each radar within one of its scans, so the old run of the radar
//! that learns last can outlast the new run of the other by less than the slower scan, and never
//! by the sum). The overlap is from the later start of the two runs to the earlier of their
//! newest plots. A plot of a radar with no code, a garbled or unvalidated code (the decoder gives those
//! no code), a non-discrete code (the last two digits 00, which includes 1200, JO 7110.66H
//! Appendix C 2.e as in `oa-flight`'s `code_is_discrete`) or a code outside 0o7777 breaks that
//! radar's run.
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
//! Storage is fixed and small (96 bytes a track): [`CODE_RADAR_SLOTS`] radars per track, times
//! as 32-bit milliseconds from a per-track base (a track silent of codes for about 24 days is
//! restarted from a new base, checked, never wrapped). A fifth radar takes the place of the
//! radar silent longest and the loss is reported to the caller, so a miss is counted, not silent.
//! Times are kept to the millisecond: runs closer than that are not told apart.

use crate::core::fusion_params::RADAR_DISAGREE_SCANS;

/// Plots in a row from one radar with one valid discrete code that make its code stable.
pub const CODE_RUN_PLOTS: u8 = 3;
/// Plots in a row applied to the track without a disagreeing pair that clear a raised flag.
pub const CODE_CLEAR_PLOTS: u8 = 3;
/// Tracks with a record at once, whatever the tracker's capacity (a record is 96 bytes).
pub const CODE_RECORDS_MAX: usize = 4096;
/// Radars remembered per track.
pub const CODE_RADAR_SLOTS: usize = 4;
/// The largest Mode 3/A code, octal 7777.
const CODE_MAX: u16 = 0o7777;
/// The marker of a slot not in use.
const FREE_RADAR: u16 = u16::MAX;
/// The scans of a radar's silence after which its code is no longer evidence.
pub const CODE_SILENT_SCANS: i64 = RADAR_DISAGREE_SCANS;
const MS: i64 = 1_000_000;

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
    /// The radar's scan period, ms.
    period_ms: u32,
    /// Time of the first plot of the run, ms from the record's base.
    start_ms: i32,
    /// Time of the radar's newest plot applied to the track, ms from the base.
    last_ms: i32,
    run: u8,
}

const FREE_RUN: RadarRun = RadarRun {
    radar: FREE_RADAR,
    code: 0,
    period_ms: 0,
    start_ms: 0,
    last_ms: 0,
    run: 0,
};

/// One track's code runs and flag state. Plain data, fixed size (A7.2: cold, per track).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackCodes {
    base_ns: i64,
    slots: [RadarRun; CODE_RADAR_SLOTS],
    active: bool,
    calm: u8,
}

impl Default for TrackCodes {
    fn default() -> Self {
        Self::new()
    }
}

/// `t_ns` in whole milliseconds from `base_ns`, if it fits.
fn offset_ms(base_ns: i64, t_ns: i64) -> Option<i32> {
    i32::try_from(i64::div_euclid(t_ns.checked_sub(base_ns)?, MS)).ok()
}

impl TrackCodes {
    pub const fn new() -> Self {
        TrackCodes {
            base_ns: 0,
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

    /// The one discrete code that every radar's current run carries, if some radar's run is at
    /// least `min_run` plots long and no radar with a run carries another.
    pub fn agreed_code(&self, min_run: u8) -> Option<u16> {
        let mut code = None;
        let mut long = false;
        for s in self
            .slots
            .iter()
            .filter(|s| s.radar != FREE_RADAR && s.run > 0)
        {
            if code.is_some_and(|c| c != s.code) {
                return None;
            }
            code = Some(s.code);
            long |= s.run >= min_run;
        }
        code.filter(|_| long)
    }

    /// The one discrete code that any radar's run carries, whatever its length.
    pub fn any_code(&self) -> Option<u16> {
        self.slots
            .iter()
            .find(|s| s.radar != FREE_RADAR && s.run > 0)
            .map(|s| s.code)
    }

    /// Notes a plot of `radar` at `t_ns` applied to the track. `code` is the plot's Mode 3/A code
    /// or `None` when it has none (the decoder leaves a garbled or unvalidated code out).
    /// `period_ns` is the radar's scan period (a period under a millisecond or over about 49
    /// days is refused as no evidence: the plot is ignored). A radar silent for more than
    /// [`CODE_SILENT_SCANS`] of its periods no longer counts. Plots arrive in time order for
    /// one radar; an older one than the radar's newest is ignored.
    pub fn observe(&mut self, radar: u16, code: Option<u16>, t_ns: i64, period_ns: i64) -> CodeObs {
        let none = CodeObs {
            edge: CodeEdge::Same,
            evicted: false,
        };
        // The number that marks a free slot is no radar.
        if radar == FREE_RADAR {
            return none;
        }
        let Some(period_ms) = u32::try_from(i64::div_euclid(period_ns, MS))
            .ok()
            .filter(|p| *p > 0)
        else {
            return none;
        };
        let usable = code.filter(|c| code_is_discrete(*c));
        if self.radars_held() == 0 {
            if usable.is_none() {
                return none;
            }
            self.base_ns = t_ns;
        }
        let now = match offset_ms(self.base_ns, t_ns) {
            Some(v) => v,
            None => {
                // Too far from the base: start the record again from here (every run is
                // far in the past, so none would count).
                self.slots = [FREE_RUN; CODE_RADAR_SLOTS];
                self.base_ns = t_ns;
                0
            }
        };
        let mut evicted = false;
        let own = self.slots.iter().position(|s| s.radar == radar);
        match (own, usable) {
            (Some(i), _) => {
                if let Some(s) = self.slots.get_mut(i) {
                    if now >= s.last_ms {
                        match usable {
                            Some(c) if s.run > 0 && s.code == c => {
                                s.run = s.run.saturating_add(1);
                            }
                            Some(c) => {
                                s.code = c;
                                s.run = 1;
                                s.start_ms = now;
                            }
                            None => {
                                s.run = 0;
                                s.start_ms = now;
                            }
                        }
                        s.last_ms = now;
                        s.period_ms = period_ms;
                    }
                }
            }
            (None, Some(c)) => {
                let at = match self.slots.iter().position(|s| s.radar == FREE_RADAR) {
                    Some(i) => Some(i),
                    None => {
                        // The radar silent longest goes (the lowest radar on a tie).
                        evicted = true;
                        self.slots
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, s)| (s.last_ms, s.radar))
                            .map(|(i, _)| i)
                    }
                };
                if let Some(s) = at.and_then(|i| self.slots.get_mut(i)) {
                    *s = RadarRun {
                        radar,
                        code: c,
                        period_ms,
                        start_ms: now,
                        last_ms: now,
                        run: 1,
                    };
                }
            }
            (None, _) => {}
        }
        // A radar silent for more than its allowance no longer speaks for the track.
        for s in &mut self.slots {
            let hold = i64::from(s.period_ms).saturating_mul(CODE_SILENT_SCANS);
            if s.radar != FREE_RADAR && i64::from(now).saturating_sub(i64::from(s.last_ms)) > hold {
                *s = FREE_RUN;
            }
        }
        let edge = self.judge();
        CodeObs { edge, evicted }
    }

    fn judge(&mut self) -> CodeEdge {
        let mut conflict = false;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                // A free slot has no run.
                if a.run < CODE_RUN_PLOTS || b.run < CODE_RUN_PLOTS || a.code == b.code {
                    continue;
                }
                // The runs overlap by the least of the four differences between an end and a start.
                let need = i64::from(a.period_ms).saturating_add(i64::from(b.period_ms));
                let overlapped = [a.last_ms, b.last_ms].iter().all(|end| {
                    [a.start_ms, b.start_ms]
                        .iter()
                        .all(|start| i64::from(*end).saturating_sub(i64::from(*start)) >= need)
                });
                if overlapped {
                    conflict = true;
                }
            }
            rest = others;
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

    const A: u16 = 0o4321;
    const B: u16 = 0o2345;
    /// One plot: time ms, radar, its period ms, code.
    type Plot = (i64, u16, i64, Option<u16>);

    /// Feeds the plots in time order; the (time ms, edge) of every change of the flag.
    fn feed(c: &mut TrackCodes, plots: &[Plot]) -> Vec<(i64, CodeEdge)> {
        let mut v = plots.to_vec();
        v.sort_by_key(|p| (p.0, p.1));
        let mut edges = Vec::new();
        for (t, radar, period, code) in v {
            let e = c.observe(radar, code, t * MS, period * MS).edge;
            if e != CodeEdge::Same {
                edges.push((t, e));
            }
        }
        edges
    }

    /// Plots of `radar` every `period` ms from `from` through `to`, with `code(t)`.
    fn train(
        radar: u16,
        period: i64,
        from: i64,
        to: i64,
        code: impl Fn(i64) -> Option<u16>,
    ) -> Vec<Plot> {
        let mut v = Vec::new();
        let mut t = from;
        while t <= to {
            v.push((t, radar, period, code(t)));
            t += period;
        }
        v
    }

    // REQ: OA-TRK-429
    #[test]
    fn discrete_codes_are_the_ones_not_ending_in_00() {
        for c in [0o0001u16, 0o1201, 0o2001, 0o4321, 0o7777, 0o7701, 0o0077] {
            assert!(code_is_discrete(c), "{c:o}");
        }
        for c in [
            0u16, 0o0100, 0o1000, 0o1200, 0o4400, 0o7500, 0o7600, 0o7700, 0o7000, 0o1300,
        ] {
            assert!(!code_is_discrete(c), "{c:o}");
        }
        assert!(!code_is_discrete(0o10001));
        assert!(!code_is_discrete(u16::MAX));
    }

    /// Radar 1 (period 12 s) on code A from 0; radar 2 (12 s, 6 s later) on code B from 126 s.
    fn pair(second: impl Fn(i64) -> Option<u16>) -> Vec<Plot> {
        let mut v = train(1, 12_000, 0, 400_000, |_| Some(A));
        v.extend(train(2, 12_000, 126_000, 400_000, second));
        v
    }

    // REQ: OA-TRK-429
    #[test]
    fn raised_when_the_runs_have_overlapped_for_two_scans_exactly() {
        let mut c = TrackCodes::new();
        // Radar 2's run starts at 126 s; its newest plot at 150 s has radar 1's newest at 144 s
        // (overlap 18 s), and radar 1's plot at 156 s makes the overlap 24 s, the two periods.
        let edges = feed(&mut c, &pair(|_| Some(B)));
        assert_eq!(edges, vec![(156_000, CodeEdge::Raised)]);
    }

    // REQ: OA-TRK-429
    #[test]
    fn the_overlap_boundary_is_the_sum_of_the_two_periods() {
        for (last1, raised) in [(150_000i64, true), (149_999, false), (151_000, true)] {
            let mut c = TrackCodes::new();
            let mut v = train(1, 12_000, 0, 138_000, |_| Some(A));
            // Radar 1's newest plot, at `last1`.
            v.push((last1, 1, 12_000, Some(A)));
            v.extend(train(2, 12_000, 126_000, 150_000, |_| Some(B)));
            let edges = feed(&mut c, &v);
            assert_eq!(!edges.is_empty(), raised, "radar 1 newest at {last1}");
        }
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_run_of_two_plots_is_not_enough_however_far_apart() {
        // Radar 2 plots twice, 30 s apart (inside its 36 s allowance), radar 1 plots densely:
        // the overlap is long enough but radar 2 has only two plots. A third makes it three.
        let mut c = TrackCodes::new();
        let mut v = train(1, 12_000, 0, 132_000, |_| Some(A));
        v.push((100_000, 2, 12_000, Some(B)));
        v.push((130_000, 2, 12_000, Some(B)));
        assert!(feed(&mut c, &v).is_empty());
        let edges = feed(&mut c, &[(150_000, 2, 12_000, Some(B))]);
        assert_eq!(edges, vec![(150_000, CodeEdge::Raised)]);
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_plot_without_a_usable_code_breaks_the_run() {
        let control = feed(&mut TrackCodes::new(), &pair(|_| Some(B)));
        let first = control[0].0;
        for bad in [None, Some(0o1200u16), Some(0o7700), Some(0o10001), Some(0)] {
            // Radar 2's third plot (150 s) is unusable: its run restarts at 162 s and reaches the
            // overlap three plots (36 s) later than the control.
            let edges = feed(
                &mut TrackCodes::new(),
                &pair(|t| if t == 150_000 { bad } else { Some(B) }),
            );
            assert_eq!(edges[0].1, CodeEdge::Raised, "{bad:?}");
            assert_eq!(edges[0].0, first + 36_000, "{bad:?}");
        }
    }

    // REQ: OA-TRK-429
    #[test]
    fn equal_codes_and_1200_never_raise() {
        assert!(feed(&mut TrackCodes::new(), &pair(|_| Some(A))).is_empty());
        let mut v = train(1, 12_000, 0, 400_000, |_| Some(0o1200));
        v.extend(train(2, 12_000, 6_000, 400_000, |_| Some(B)));
        let mut c = TrackCodes::new();
        assert!(feed(&mut c, &v).is_empty());
        assert_eq!(c.radars_held(), 1);
    }

    /// A real change at `t_change`: each plot shows the new code when it is at or after the change
    /// plus its radar's lag.
    fn change(fast_first: bool, t_change: i64, lag_fast: i64, lag_slow: i64) -> Vec<Plot> {
        let (rf, rs) = if fast_first { (1u16, 2u16) } else { (2, 1) };
        let phase_slow = 5_000;
        let mut v = train(rf, 4_800, 0, 400_000, |t| {
            Some(if t >= t_change + lag_fast { B } else { A })
        });
        v.extend(train(rs, 12_000, phase_slow, 400_000, |t| {
            Some(if t >= t_change + lag_slow { B } else { A })
        }));
        v
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_real_code_change_raises_nothing_with_a_fast_and_a_slow_radar() {
        // The change at every half second of a slow scan, either radar the fast one, and every
        // lag from none to the lagging radar's whole scan less a millisecond.
        for fast_first in [true, false] {
            for step in 0..24i64 {
                let t_change = 120_000 + step * 500;
                for (lf, ls) in [(0, 0), (4_799, 0), (0, 11_999), (4_799, 11_999)] {
                    let plots = change(fast_first, t_change, lf, ls);
                    let edges = feed(&mut TrackCodes::new(), &plots);
                    assert!(
                        edges.is_empty(),
                        "fast first {fast_first}, change {t_change}, lags {lf} {ls}: {edges:?}"
                    );
                }
            }
        }
    }

    // REQ: OA-TRK-429
    #[test]
    fn two_aircraft_with_different_codes_on_a_fast_and_a_slow_radar_raise_within_three_slow_scans()
    {
        // The slow radar's second code starts at 100 s; the fast radar's run is long.
        let mut v = train(1, 4_800, 0, 300_000, |_| Some(A));
        v.extend(train(2, 12_000, 100_000, 300_000, |_| Some(B)));
        let edges = feed(&mut TrackCodes::new(), &v);
        let (t, e) = edges[0];
        assert_eq!(e, CodeEdge::Raised);
        assert!((116_800..=136_000).contains(&t), "{t}");
        // And the other way round.
        let mut v = train(2, 4_800, 0, 300_000, |_| Some(A));
        v.extend(train(1, 12_000, 100_000, 300_000, |_| Some(B)));
        assert_eq!(feed(&mut TrackCodes::new(), &v)[0].1, CodeEdge::Raised);
    }

    // REQ: OA-TRK-429
    #[test]
    fn clears_on_the_third_plot_with_no_disagreeing_pair_and_not_the_second() {
        let mut c = TrackCodes::new();
        // Raised at 156 s. Radar 2 reports A from 162 s: plots at 162 (1), 168 (2), 174 (3).
        let edges = feed(&mut c, &{
            let mut v = train(1, 12_000, 0, 400_000, |_| Some(A));
            v.extend(train(2, 12_000, 126_000, 400_000, |t| {
                if t < 162_000 {
                    Some(B)
                } else {
                    Some(A)
                }
            }));
            v
        });
        assert_eq!(edges[0], (156_000, CodeEdge::Raised));
        // The plots after 156 s in order: r2 162 (calm 1), r1 168 (2), r2 174?? r1 plots at 12k.
        // r1: 156, 168, 180; r2: 150, 162, 174 -> after 156: 162, 168, 174 -> cleared at 174.
        assert_eq!(edges[1], (174_000, CodeEdge::Cleared));
        assert_eq!(edges.len(), 2);
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_return_of_the_disagreement_restarts_the_clearing_count() {
        let mut c = TrackCodes::new();
        // Radar 2 loses its code at 162 and 174 s (calm 1 at 162, 2 at 168, 3rd plot 174 would
        // clear), but its third plot is 174 s with code B again after a plot with B at 162.
        let mut v = train(1, 12_000, 0, 600_000, |_| Some(A));
        v.extend(train(2, 12_000, 126_000, 600_000, |t| {
            if t == 162_000 {
                None
            } else {
                Some(B)
            }
        }));
        let edges = feed(&mut c, &v);
        // Raised at 156 s; the unusable plot at 162 s breaks radar 2's run, so there is no pair:
        // plots at 162 (1) and 168 (2) are calm, and 174 s is radar 2's B with run 1 (calm 3).
        assert_eq!(edges[0], (156_000, CodeEdge::Raised));
        assert_eq!(edges[1], (174_000, CodeEdge::Cleared));
        // It is raised again once radar 2 has a run and the overlap again.
        assert_eq!(edges[2].1, CodeEdge::Raised);
    }

    // REQ: OA-TRK-429
    #[test]
    fn clears_when_a_radar_has_been_silent_for_more_than_the_allowed_scans() {
        let mut c = TrackCodes::new();
        let mut v = train(1, 12_000, 0, 156_000, |_| Some(A));
        v.extend(train(2, 12_000, 126_000, 150_000, |_| Some(B)));
        assert_eq!(feed(&mut c, &v).len(), 1);
        assert!(c.is_active());
        // Radar 2's newest plot is at 150 s. Radar 1 at exactly three scans later: still counts.
        assert_eq!(
            c.observe(1, Some(A), 186_000 * MS, 12_000 * MS).edge,
            CodeEdge::Same
        );
        assert!(c.is_active());
        // A millisecond more and radar 2 no longer speaks for the track: cleared at once.
        assert_eq!(
            c.observe(1, Some(A), 186_001 * MS, 12_000 * MS).edge,
            CodeEdge::Cleared
        );
        assert!(!c.is_active());
        assert_eq!(c.radars_held(), 1);
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_fifth_radar_takes_the_slot_of_the_one_silent_longest_and_says_so() {
        let mut c = TrackCodes::new();
        let long = 100_000 * MS;
        for (i, radar) in [10u16, 11, 12, 13].into_iter().enumerate() {
            let o = c.observe(radar, Some(A), i as i64 * 12_000 * MS, long);
            assert!(!o.evicted);
        }
        assert_eq!(c.radars_held(), 4);
        assert!(c.observe(14, Some(A), 60_000 * MS, long).evicted);
        assert_eq!(c.radars_held(), 4);
        assert!(c.observe(10, Some(A), 72_000 * MS, long).evicted);
        // 14 took the slot of 10, then 10 that of 11, the one silent longest by then.
        assert_eq!(c.slots.map(|s| s.radar), [14, 10, 12, 13]);
        // An unusable plot of a radar with no slot takes none.
        assert!(!c.observe(20, None, 84_000 * MS, long).evicted);
        assert_eq!(c.radars_held(), 4);
    }

    // REQ: OA-TRK-429
    // Derivation: 65535 marks a free slot, so no radar has it. With all four slots held, a plot under that number
    // must take none of them.
    #[test]
    fn a_plot_under_the_free_slot_number_takes_no_radars_slot() {
        let mut c = TrackCodes::new();
        let long = 100_000 * MS;
        for (i, radar) in [10u16, 11, 12, 13].into_iter().enumerate() {
            c.observe(radar, Some(A), i as i64 * 12_000 * MS, long);
        }
        let before = c;
        let o = c.observe(FREE_RADAR, Some(B), 60_000 * MS, long);
        assert!(!o.evicted);
        assert_eq!(o.edge, CodeEdge::Same);
        assert_eq!(c.radars_held(), 4);
        assert_eq!(c, before);
        // With every slot free it starts no record either.
        let mut empty = TrackCodes::new();
        let o = empty.observe(FREE_RADAR, Some(B), 60_000 * MS, long);
        assert_eq!(o.edge, CodeEdge::Same);
        assert_eq!(empty, TrackCodes::new());
    }

    // REQ: OA-TRK-429
    #[test]
    fn a_record_far_from_its_base_starts_again_and_a_bad_period_is_ignored() {
        let mut c = TrackCodes::new();
        let day = 86_400_000 * MS;
        c.observe(1, Some(A), 0, 12_000 * MS);
        // 30 days later does not fit 32-bit milliseconds from the base: restart, no panic.
        let o = c.observe(2, Some(B), 30 * day, 12_000 * MS);
        assert_eq!(o.edge, CodeEdge::Same);
        assert_eq!(c.radars_held(), 1);
        // A period under a millisecond is no evidence.
        let mut c = TrackCodes::new();
        c.observe(1, Some(A), 0, 999_999);
        assert_eq!(c.radars_held(), 0);
    }

    #[test]
    fn the_agreed_code_is_the_one_every_run_carries_once_one_run_is_long_enough() {
        let mut c = TrackCodes::new();
        assert_eq!(c.agreed_code(2), None);
        assert_eq!(c.any_code(), None);
        // A plot with no code and a code that is not discrete leave the record empty.
        c.observe(0, None, 0, 4_800 * MS);
        c.observe(0, Some(0o1200), 0, 4_800 * MS);
        assert_eq!(c.any_code(), None);
        c.observe(0, Some(A), 0, 4_800 * MS);
        assert_eq!((c.agreed_code(1), c.agreed_code(2)), (Some(A), None));
        c.observe(0, Some(A), 4_800 * MS, 4_800 * MS);
        assert_eq!(c.agreed_code(2), Some(A));
        // A second radar on the same code keeps it; on another code there is no agreed code.
        c.observe(1, Some(A), 5_000 * MS, 4_800 * MS);
        assert_eq!(c.agreed_code(2), Some(A));
        c.observe(1, Some(B), 9_800 * MS, 4_800 * MS);
        assert_eq!(c.agreed_code(1), None);
        assert_eq!(c.any_code(), Some(A));
        // A plot with no code ends a radar's run.
        let mut d = TrackCodes::new();
        d.observe(0, Some(A), 0, 4_800 * MS);
        d.observe(0, Some(A), 4_800 * MS, 4_800 * MS);
        d.observe(0, None, 9_600 * MS, 4_800 * MS);
        assert_eq!(d.agreed_code(1), None);
        // A radar whose run has ended speaks for no code: it is neither the any-code nor in the way
        // of the agreed one.
        assert_eq!(d.any_code(), None);
        d.observe(1, Some(B), 10_000 * MS, 4_800 * MS);
        assert_eq!(d.any_code(), Some(B));
        assert_eq!(d.agreed_code(1), Some(B));
        assert_eq!(d.agreed_code(2), None);
        d.observe(1, Some(B), 14_800 * MS, 4_800 * MS);
        assert_eq!(d.agreed_code(2), Some(B));
    }
}
