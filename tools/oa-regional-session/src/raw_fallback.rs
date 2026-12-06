//! The live step-down to a raw picture when tracking fails (OA-DSP-132). Shell, one per session.
//!
//! The session keeps the newest position report of each address as it arrives, before and apart
//! from the tracker. Each frame it decides from what it already sees whether tracking has failed,
//! and holds that decision until tracking has been healthy for [`RECOVERY_FRAMES`] frames in a
//! row. The decision is made once per frame, so the frame that trips it is already drawn raw.

use oa_scope_replay::raw::RAW_STALE_CUTOFF_NS;

/// Position reports offered to the tracker in one frame, at least which, none of them taken by
/// it, is a failure. OUR CHOICE: a single refused report is ordinary (a jump, a duplicate); five
/// in one frame with none taken is not. At the 1 s frame the real hour offers about 1,250 a frame.
pub(crate) const FAIL_MIN_OFFERED: u32 = 5;
/// Frames of healthy tracking in a row before the tracks come back. OUR CHOICE: 10 frames, 10 s at
/// the 1 s cutoff; no standard gives one. A failing frame, and a frame with no report the tracker
/// took, start the count again.
pub(crate) const RECOVERY_FRAMES: u32 = 10;
/// Reports arriving this long, ns, with the tracker taking none of them, is a failure (while the
/// newest is under that old). The same 3 s as the raw picture's age cutoff.
pub(crate) const STALE_LIMIT_NS: i64 = RAW_STALE_CUTOFF_NS;
/// A raw report older than this is dropped from the table, ns: the picture shows nothing past
/// [`STALE_LIMIT_NS`], so the table holds the live aircraft and not every address of the hour (a
/// second more than the picture needs).
const KEEP_NS: i64 = RAW_STALE_CUTOFF_NS + 1_000_000_000;
/// Half the 32-bit millisecond range of a table entry's time.
const HALF_RANGE_MS: i64 = 1 << 31;
/// Changes kept in the log; later ones are counted in `log_overflow`.
pub(crate) const LOG_CAPACITY: usize = 64;

/// Why the picture changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawFallbackCause {
    /// At least [`FAIL_MIN_OFFERED`] reports were offered to the tracker in the frame and it took
    /// none.
    AllReportsRefused,
    /// Reports have arrived for [`STALE_LIMIT_NS`] or more with the tracker taking none, and the
    /// newest is under that old.
    OutputStale,
    /// Tracking was healthy for [`RECOVERY_FRAMES`] frames in a row.
    Recovered,
    /// The console stopped showing surveillance while the raw picture was in force.
    ModeChanged,
}

/// One change of picture, as logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawFallbackChange {
    pub time_ns: i64,
    /// The session's frame count when it changed.
    pub frame: u64,
    /// True for the step down to the raw picture, false for the return to tracks.
    pub to_raw: bool,
    pub cause: RawFallbackCause,
}

/// The newest report of one address, 16 bytes: the time is in whole milliseconds after the table's
/// `base_ns`, so the table of a busy hour stays small.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawObs {
    addr: u32,
    t_ms: u32,
    lat_e7: i32,
    lon_e7: i32,
}

/// The raw picture's state: the newest report of each address and the step-down decision.
// A7.2: cold struct, one per session.
#[derive(Clone, Debug, Default)]
pub struct RawFallback {
    obs: Vec<RawObs>,
    /// The time the table's `t_ms` counts from; none while the table is empty of any report.
    base_ns: Option<i64>,
    capacity: usize,
    active: bool,
    streak: u32,
    frame_offered: u32,
    frame_accepted: u32,
    /// The arrival time of the first report since the tracker last took one; none while it takes
    /// them.
    unaccepted_since_ns: Option<i64>,
    newest_raw_ns: Option<i64>,
    evaluated_at: Option<i64>,
    frames_raw: u64,
    enters: u64,
    exits: u64,
    refused_capacity: u64,
    injected_refusals: u64,
    inject: bool,
    log: Vec<RawFallbackChange>,
    log_overflow: u64,
    frame_no: u64,
    /// The block policies of the frame's raw targets (symbol only), kept for the declutter pass.
    pub(crate) policies: Vec<oa_display::core::traffic::TrafficBlockPolicy>,
}

impl RawFallback {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            // Reserved but not touched: a page counts once a report lands on it.
            obs: Vec::with_capacity(capacity),
            capacity,
            ..Self::default()
        }
    }

    /// Starts a frame: the per-frame counts are zero.
    pub(crate) fn begin_frame(&mut self) {
        self.frame_offered = 0;
        self.frame_accepted = 0;
        self.frame_no = self.frame_no.saturating_add(1);
    }

    /// Notes a position report, as `(time, latitude, longitude)`, as it arrives and before the
    /// tracker sees it. True when the drill makes the tracker refuse it (counted).
    pub(crate) fn note_report(&mut self, addr: u32, at: (i64, i32, i32)) -> bool {
        let (t_ns, lat_e7, lon_e7) = at;
        self.keep_report(addr, t_ns, lat_e7, lon_e7);
        if self.inject {
            self.injected_refusals += 1;
        }
        self.inject
    }

    fn keep_report(&mut self, addr: u32, t_ns: i64, lat_e7: i32, lon_e7: i32) {
        self.unaccepted_since_ns.get_or_insert(t_ns);
        self.newest_raw_ns = Some(self.newest_raw_ns.map_or(t_ns, |n| n.max(t_ns)));
        let Some(t_ms) = self.ms_after_base(t_ns) else {
            // More than 24.8 days from the first report: start the table again from this one.
            self.obs.clear();
            self.base_ns = None;
            self.keep_report(addr, t_ns, lat_e7, lon_e7);
            return;
        };
        let row = RawObs {
            addr,
            t_ms,
            lat_e7,
            lon_e7,
        };
        match self.obs.binary_search_by_key(&addr, |o| o.addr) {
            Ok(i) => {
                if let Some(o) = self.obs.get_mut(i) {
                    if t_ms >= o.t_ms {
                        *o = row;
                    }
                }
            }
            Err(i) => {
                if self.obs.len() >= self.capacity {
                    self.refused_capacity += 1;
                } else {
                    self.obs.insert(i, row);
                }
            }
        }
    }

    /// `t_ns` in whole milliseconds after the base. The base is set at the first report, 2^31 ms
    /// (24.8 days) before it, so a report may be that much earlier or later than the first. None
    /// when it is further out than that.
    fn ms_after_base(&mut self, t_ns: i64) -> Option<u32> {
        let base = *self
            .base_ns
            .get_or_insert_with(|| t_ns.saturating_sub(HALF_RANGE_MS * 1_000_000));
        u32::try_from(t_ns.checked_sub(base)? / 1_000_000).ok()
    }

    fn row_time_ns(&self, o: &RawObs) -> i64 {
        self.base_ns
            .unwrap_or(0)
            .saturating_add(i64::from(o.t_ms) * 1_000_000)
    }

    /// Notes the tracker's answer to one report: `accepted` when it applied, started or restarted
    /// a track with it.
    pub(crate) fn note_offered(&mut self, accepted: bool) {
        self.frame_offered = self.frame_offered.saturating_add(1);
        if accepted {
            self.frame_accepted = self.frame_accepted.saturating_add(1);
            self.unaccepted_since_ns = None;
        }
    }

    /// Makes the tracker refuse every report from now on, as a failed tracker would (a drill; the
    /// reports are still kept for the raw picture).
    pub(crate) fn set_injected_failure(&mut self, on: bool) {
        self.inject = on;
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// The frame's decision. Done once per frame time; a second call returns the same answer.
    pub(crate) fn evaluate(&mut self, time_ns: i64, enabled: bool) -> bool {
        if self.evaluated_at == Some(time_ns) {
            return self.active;
        }
        self.evaluated_at = Some(time_ns);
        if !enabled {
            if self.active {
                self.change(time_ns, false, RawFallbackCause::ModeChanged);
            }
            self.prune(time_ns);
            return false;
        }
        let cause = self.failure(time_ns);
        let healthy = cause.is_none() && self.frame_accepted >= 1;
        if !self.active {
            if let Some(cause) = cause {
                self.change(time_ns, true, cause);
            }
        } else if healthy {
            self.streak += 1;
            if self.streak >= RECOVERY_FRAMES {
                self.change(time_ns, false, RawFallbackCause::Recovered);
            }
        } else {
            self.streak = 0;
        }
        if self.active {
            self.frames_raw += 1;
        }
        self.prune(time_ns);
        self.active
    }

    fn failure(&self, time_ns: i64) -> Option<RawFallbackCause> {
        if self.frame_offered >= FAIL_MIN_OFFERED && self.frame_accepted == 0 {
            return Some(RawFallbackCause::AllReportsRefused);
        }
        let newest = self.newest_raw_ns?;
        let arriving = time_ns.saturating_sub(newest) <= STALE_LIMIT_NS;
        let behind = newest.saturating_sub(self.unaccepted_since_ns?);
        (arriving && behind >= STALE_LIMIT_NS).then_some(RawFallbackCause::OutputStale)
    }

    fn change(&mut self, time_ns: i64, to_raw: bool, cause: RawFallbackCause) {
        self.active = to_raw;
        self.streak = 0;
        if to_raw {
            self.enters += 1;
        } else {
            self.exits += 1;
        }
        if self.log.len() < LOG_CAPACITY {
            self.log.push(RawFallbackChange {
                time_ns,
                frame: self.frame_no,
                to_raw,
                cause,
            });
        } else {
            self.log_overflow += 1;
        }
    }

    fn prune(&mut self, time_ns: i64) {
        let base = self.base_ns.unwrap_or(0);
        self.obs.retain(|o| {
            let t_ns = base.saturating_add(i64::from(o.t_ms) * 1_000_000);
            time_ns.saturating_sub(t_ns) <= KEEP_NS
        });
    }

    /// The age of the newest report at `time_ns`, ns; none before any report.
    pub(crate) fn newest_age_ns(&self, time_ns: i64) -> Option<i64> {
        self.newest_raw_ns.map(|n| time_ns.saturating_sub(n).max(0))
    }

    /// The kept reports as `(address, time ns, latitude, longitude)`, by address. The time is
    /// rounded down to the millisecond.
    pub(crate) fn observations(&self) -> impl Iterator<Item = (u32, i64, i32, i32)> + '_ {
        self.obs
            .iter()
            .map(|o| (o.addr, self.row_time_ns(o), o.lat_e7, o.lon_e7))
    }

    pub(crate) fn rows_for_accounting(&self) -> (&Vec<RawObs>, &Vec<RawFallbackChange>) {
        (&self.obs, &self.log)
    }

    /// The counts of the session so far.
    #[must_use]
    pub fn counts(&self) -> RawFallbackCounts {
        RawFallbackCounts {
            active: self.active,
            frames_raw: self.frames_raw,
            enters: self.enters,
            exits: self.exits,
            refused_capacity: self.refused_capacity,
            injected_refusals: self.injected_refusals,
            log_overflow: self.log_overflow,
        }
    }

    /// The changes so far, oldest first (at most [`LOG_CAPACITY`]).
    #[must_use]
    pub fn log(&self) -> &[RawFallbackChange] {
        &self.log
    }
}

/// The raw picture's counts, as a frame carries them. A7.2: cold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawFallbackCounts {
    /// The frame was drawn as the raw picture.
    pub active: bool,
    /// Frames drawn as the raw picture so far.
    pub frames_raw: u64,
    /// Steps down to the raw picture, and returns to tracks.
    pub enters: u64,
    pub exits: u64,
    /// Reports not kept because the table was full.
    pub refused_capacity: u64,
    /// Reports the drill made the tracker refuse.
    pub injected_refusals: u64,
    /// Changes not in the log because it was full.
    pub log_overflow: u64,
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

    const S: i64 = 1_000_000_000;
    const MS: i64 = 1_000_000;

    /// One frame at second `t`: `offered` reports, `accepted` of them taken.
    fn frame(f: &mut RawFallback, t: i64, offered: u32, accepted: u32) -> bool {
        f.begin_frame();
        for k in 0..offered {
            f.note_report(k + 1, (t * S, 0, 0));
            f.note_offered(k < accepted);
        }
        f.evaluate(t * S, true)
    }

    // REQ: OA-DSP-132
    #[test]
    fn five_reports_with_none_taken_trip_it_in_that_frame_and_four_do_not() {
        let mut f = RawFallback::new(100);
        assert!(!frame(&mut f, 1, 100, 100));
        assert!(!frame(&mut f, 2, FAIL_MIN_OFFERED - 1, 0));
        assert!(frame(&mut f, 3, FAIL_MIN_OFFERED, 0));
        assert_eq!(f.log().len(), 1);
        assert_eq!(f.log()[0].cause, RawFallbackCause::AllReportsRefused);
        assert!(f.log()[0].to_raw);
    }

    // REQ: OA-DSP-132
    #[test]
    fn it_returns_on_exactly_the_recovery_frame_and_any_bad_frame_restarts_the_count() {
        let mut f = RawFallback::new(100);
        assert!(frame(&mut f, 1, 10, 0));
        // Nine healthy frames: still raw. The tenth: tracks.
        for t in 2..=10 {
            assert!(frame(&mut f, t, 10, 10), "frame {t}");
        }
        // A failing frame in the run starts it again.
        assert!(frame(&mut f, 11, 10, 0));
        for t in 12..=20 {
            assert!(frame(&mut f, t, 10, 10), "frame {t}");
        }
        assert!(!frame(&mut f, 21, 10, 10));
        let c = f.counts();
        assert_eq!((c.enters, c.exits), (1, 1));
        assert_eq!(c.frames_raw, 20);
        let last = f.log().last().copied().expect("a change");
        assert_eq!(
            (last.to_raw, last.cause),
            (false, RawFallbackCause::Recovered)
        );
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_frame_with_no_report_taken_is_not_healthy_and_does_not_count() {
        let mut f = RawFallback::new(100);
        assert!(frame(&mut f, 1, 10, 0));
        for t in 2..=6 {
            assert!(frame(&mut f, t, 10, 10));
        }
        assert!(frame(&mut f, 7, 0, 0));
        for t in 8..=16 {
            assert!(frame(&mut f, t, 10, 10), "frame {t}");
        }
        assert!(!frame(&mut f, 17, 10, 10));
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_console_that_stops_showing_surveillance_ends_the_picture_and_logs_it() {
        let mut f = RawFallback::new(100);
        assert!(frame(&mut f, 1, 10, 0));
        f.begin_frame();
        assert!(!f.evaluate(2 * S, false));
        assert!(!f.is_active());
        let last = f.log().last().copied().expect("a change");
        assert_eq!(
            (last.to_raw, last.cause),
            (false, RawFallbackCause::ModeChanged)
        );
        // Disabled and not active: nothing is logged.
        f.begin_frame();
        assert!(!f.evaluate(3 * S, false));
        assert_eq!(f.log().len(), 2);
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_stale_output_with_reports_arriving_trips_it_at_exactly_the_limit() {
        let mut f = RawFallback::new(100);
        f.begin_frame();
        f.note_report(1, (0, 0, 0));
        f.note_offered(true);
        assert!(!f.evaluate(0, true));
        // Reports go on arriving and the tracker takes none: the first not taken is at 1 s.
        for t in 1..4 {
            f.begin_frame();
            f.note_report(1, (t * S, 0, 0));
            assert!(!f.evaluate(t * S, true), "second {t}");
        }
        f.begin_frame();
        f.note_report(1, (4 * S, 0, 0));
        assert!(f.evaluate(4 * S, true));
        assert_eq!(f.log()[0].cause, RawFallbackCause::OutputStale);
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_first_report_after_a_long_gap_is_not_a_stale_output() {
        let mut f = RawFallback::new(100);
        f.begin_frame();
        f.note_report(1, (0, 0, 0));
        f.note_offered(true);
        assert!(!f.evaluate(0, true));
        // 600 s of nothing, then a report the tracker only holds, then one it takes.
        f.begin_frame();
        f.note_report(2, (600 * S, 0, 0));
        assert!(!f.evaluate(600 * S, true));
        f.begin_frame();
        f.note_report(2, (601 * S, 0, 0));
        f.note_offered(true);
        assert!(!f.evaluate(601 * S, true));
    }

    // REQ: OA-DSP-132
    #[test]
    fn no_report_arriving_is_an_outage_and_not_a_tracking_failure() {
        let mut f = RawFallback::new(100);
        assert!(!frame(&mut f, 1, 10, 10));
        for t in 2..20 {
            f.begin_frame();
            assert!(!f.evaluate(t * S, true), "second {t}");
        }
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_table_keeps_the_newest_report_of_each_address_and_is_bounded() {
        let mut f = RawFallback::new(2);
        f.note_report(5, (10 * MS, 1, 1));
        f.note_report(5, (5 * MS, 2, 2));
        f.note_report(5, (20 * MS, 3, 3));
        f.note_report(7, (MS, 4, 4));
        f.note_report(9, (MS, 5, 5));
        let rows: Vec<(u32, i64, i32)> =
            f.observations().map(|(a, t, lat, _)| (a, t, lat)).collect();
        assert_eq!(rows, [(5, 20 * MS, 3), (7, MS, 4)]);
        assert_eq!(f.counts().refused_capacity, 1);
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_report_is_refused_and_counted_only_while_the_drill_is_on_and_is_kept_either_way() {
        let mut f = RawFallback::new(10);
        assert!(!f.note_report(1, (S, 0, 0)));
        f.set_injected_failure(true);
        assert!(f.note_report(2, (S, 0, 0)));
        assert!(f.note_report(3, (S, 0, 0)));
        f.set_injected_failure(false);
        assert!(!f.note_report(4, (S, 0, 0)));
        assert_eq!(f.counts().injected_refusals, 2);
        assert_eq!(f.observations().count(), 4);
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_report_older_than_the_keep_time_is_dropped_and_the_age_line_still_reads_the_newest() {
        let mut f = RawFallback::new(10);
        f.begin_frame();
        f.note_report(1, (0, 0, 0));
        f.note_report(2, (3 * S, 0, 0));
        f.note_offered(true);
        f.evaluate(KEEP_NS, true);
        assert_eq!(f.observations().count(), 2);
        f.begin_frame();
        f.note_offered(true);
        f.evaluate(KEEP_NS + 1, true);
        assert_eq!(f.observations().count(), 1);
        assert_eq!(f.newest_age_ns(KEEP_NS + 1), Some(KEEP_NS + 1 - 3 * S));
        assert_eq!(f.newest_age_ns(0), Some(0));
    }

    // REQ: OA-DSP-132
    #[test]
    fn a_report_a_month_from_the_first_restarts_the_table_and_one_a_day_away_does_not() {
        let day = 86_400 * S;
        let mut f = RawFallback::new(10);
        f.note_report(1, (100 * day, 1, 1));
        f.note_report(2, (101 * day, 2, 2));
        f.note_report(3, (99 * day, 3, 3));
        assert_eq!(f.observations().count(), 3);
        f.note_report(4, (131 * day, 4, 4));
        let rows: Vec<u32> = f.observations().map(|(a, ..)| a).collect();
        assert_eq!(rows, [4]);
        let (_, t, _, _) = f.observations().next().unwrap();
        assert_eq!(t, 131 * day);
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_log_is_bounded_and_counts_what_it_cannot_hold() {
        let mut f = RawFallback::new(10);
        let mut t = 1;
        for _ in 0..(LOG_CAPACITY / 2 + 3) {
            assert!(frame(&mut f, t, 10, 0));
            t += 1;
            for _ in 0..RECOVERY_FRAMES {
                frame(&mut f, t, 10, 10);
                t += 1;
            }
        }
        assert_eq!(f.log().len(), LOG_CAPACITY);
        assert_eq!(f.counts().log_overflow, 6);
    }
}
