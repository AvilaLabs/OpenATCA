//! The live step-down to a raw picture when tracking fails (OA-DSP-146). Shell, one per session.
//!
//! The session keeps the newest position report of each address as it arrives, before and apart
//! from the tracker. Each frame it decides from what it already sees whether tracking has failed,
//! and holds that decision until tracking has been healthy for [`RECOVERY_FRAMES`] frames in a
//! row. The decision is made once per frame, so the frame that trips it is already drawn raw.

use crate::state_column::{option_decode, option_encode};
use crate::surveillance::RECOVERABLE_BUILD_ERRORS;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_scope_replay::raw::RAW_STALE_CUTOFF_NS;

/// Reports offered in a frame that the tracker neither took nor counted a reason for (nothing it
/// counts moved), at least which, make the frame short. OUR CHOICE: five, as [`FAIL_MIN_OFFERED`].
/// Measured on the real hour and the synthetic loads, a frame has none (OA-DSP-146).
pub(crate) const PARTIAL_MIN_UNEXPLAINED: u32 = 5;
/// A short frame also has at least this many thousandths of its offers unexplained. OUR CHOICE: 10,
/// which is 1%, or 13 of the real hour's 1,250 a frame, with 0 measured in normal running.
pub(crate) const PARTIAL_MIN_PERMILLE: u64 = 10;
/// The frames the shortfall is judged over, and the short frames among them that are a failure: the
/// shortfall is held, not a single frame's, and a frame that is not short in between does not hide
/// it. OUR CHOICE: 3 of the last 5 frames, 5 s at the 1 s frame; the 3rd short frame of 5 trips it
/// (2 of 5 do not, and an alternating run of short and ordinary frames trips it on its 3rd short).
pub(crate) const PARTIAL_WINDOW_FRAMES: u32 = 5;
pub(crate) const PARTIAL_HOLD_FRAMES: u32 = 3;
/// The counts of [`RawFallback::unexplained_moved`], with the default an array that long lacks.
#[derive(Clone, Debug)]
struct MovedCounts([u32; MOVED_SLOTS]);

impl Default for MovedCounts {
    fn default() -> Self {
        Self([0; MOVED_SLOTS])
    }
}

/// Room for the counters a diagnostic of the unexplained reports names.
pub(crate) const MOVED_SLOTS: usize = 64;
/// Position reports the tracker refused in one frame, at least which, with none taken, is a
/// failure. OUR CHOICE: a single refused report is ordinary (a jump, a duplicate); five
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
    /// At least [`FAIL_MIN_OFFERED`] reports were refused by the tracker in the frame and it took
    /// none.
    AllReportsRefused,
    /// Reports have arrived for [`STALE_LIMIT_NS`] or more with the tracker taking none, and the
    /// newest is under that old.
    OutputStale,
    /// The tracker failed in the frame (a panic while it applied a report), whatever it offered.
    TrackerFault,
    /// The tracker took some reports and silently dropped others: [`PARTIAL_HOLD_FRAMES`] of the
    /// last [`PARTIAL_WINDOW_FRAMES`] frames each had [`PARTIAL_MIN_UNEXPLAINED`] or more reports,
    /// and [`PARTIAL_MIN_PERMILLE`] thousandths or more of its offers, that it neither took nor counted
    /// a reason for.
    ReportsDropped,
    /// The tracker's output for the frame could not be built for want of room (lost work, a full
    /// table, a count that overflowed, the live identity budget); the frame is drawn as the raw picture instead of ending the session.
    OutputUnbuildable,
    /// Tracking was healthy for [`RECOVERY_FRAMES`] frames in a row.
    Recovered,
    /// The console stopped showing surveillance while the raw picture was in force.
    ModeChanged,
}

/// What the tracker did with one report offered to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// It applied, started or restarted a track with the report.
    Taken,
    /// It did not take a report it should have: refused by validation, a jump, a numerical failure
    /// or a full table, or nothing counted at all. The only kind that counts as failure.
    Refused,
    /// The same time and sensor as the newest update of the track.
    Duplicate,
    /// Older than the track's out-of-order window or ring: a replay of what it has seen.
    Late,
    /// Held by the time gate, or dropped as ahead of it, or an address the flood rule refused
    /// (OA-TRK-450): the tracker is waiting or defending its table, not failing.
    Held,
}

/// What the last raw frame left out, as the frame reports it. A7.2: cold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawFrameStats {
    /// Reports and positions not drawn that the notice counts: those the table refused for room,
    /// the reducer's refusals for room, positions not on the globe or that do not project, and
    /// addresses whose newest time has two payloads. Off-map positions are not among them.
    pub not_shown: u32,
    /// Addresses the reducer left out for age (older than 3 s).
    pub stale: u32,
    /// Addresses the reducer left out for contradictory payloads at their newest time.
    pub conflicting: u32,
    /// Targets the reducer's set refused for room.
    pub refused_capacity: u32,
}

/// The columns the reducer reads, rebuilt in place each raw frame: they keep their room from frame
/// to frame, so a raw frame allocates nothing once the table has been that large. Empty, with no
/// room, until the first raw frame.
// A7.2: cold struct, one per session.
#[derive(Clone, Debug, Default)]
pub(crate) struct RawColumns {
    pub(crate) t_ns: Vec<i64>,
    pub(crate) addr: Vec<u32>,
    pub(crate) lat_e7: Vec<i32>,
    pub(crate) lon_e7: Vec<i32>,
    /// Altitude, ground speed and track are not known from a bare report: all unknown.
    pub(crate) alt_ft: Vec<i32>,
    pub(crate) unknown_u16: Vec<u16>,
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
    /// For a step down, the first error building the tracker's output in the picture, when there
    /// was one.
    pub error: Option<&'static str>,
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
    frame_refused: u32,
    frame_accepted: u32,
    /// The tracker failed while applying a report in this frame.
    frame_fault: bool,
    duplicates: u64,
    late: u64,
    held: u64,
    faults: u64,
    /// Reports offered in this frame, and those of them the tracker neither took nor counted a
    /// reason for.
    frame_offered: u32,
    frame_unexplained: u32,
    /// What the radar fusion's ledger gave at the end of the last frame, taken into this one: the
    /// fusion applies a frame's reports when the frame advances, which is after the frame's
    /// decision, so its shortfall is judged one frame later (OA-DSP-146).
    carry_offered: u32,
    carry_unexplained: u32,
    /// The plots the fusion applied in it: a session with no ADS-B reports is taking input when its
    /// plots are applied.
    carry_accepted: u32,
    /// Fused reports (ADS-B and plots) offered, and those that ended in no counted disposition, by
    /// kind, over the session; the reports the drill dropped in the fusion.
    fused_offered_adsb: u64,
    fused_offered_plots: u64,
    fused_unexplained_adsb: u64,
    fused_unexplained_plots: u64,
    fused_drill_dropped: u64,
    /// The last [`PARTIAL_WINDOW_FRAMES`] frames, each place the frame that is that many frames old
    /// at the next one: set when the frame was short.
    short_ring: [bool; PARTIAL_WINDOW_FRAMES as usize],
    short_at: usize,
    /// This frame was short.
    frame_short: bool,
    /// The first build error of the picture in force, for the log.
    episode_error: Option<&'static str>,
    unexplained: u64,
    offered: u64,
    /// For the reports no disposition counter explained, how many moved each other counter
    /// ([`crate::surveillance::OTHER_COUNTER_NAMES`]): a diagnostic, read by the scale tool's report.
    unexplained_moved: MovedCounts,
    /// The most unexplained reports in any one frame, for the measurement.
    max_frame_unexplained: u32,
    /// Frames whose tracker output could not be built.
    build_faults: u64,
    /// A drill: drop one report in this many silently, inside the tracker path; 0 for none.
    inject_drop_every: u32,
    drop_seen: u64,
    dropped_silently: u64,
    silent_drop: bool,
    /// A drill: the frame's output cannot be built.
    inject_build: bool,
    /// The arrival time of the first report, in the first frame since the tracker last took one in
    /// which it took none; none while it takes them.
    unaccepted_since_ns: Option<i64>,
    /// The arrival time of the earliest report of the frame that the tracker did not take.
    frame_first_unaccepted_ns: Option<i64>,
    /// The arrival time of the report last noted, for the tracker's answer that follows it.
    last_report_ns: i64,
    newest_raw_ns: Option<i64>,
    /// The newest source stamp of the reports kept, for the age the notice states.
    newest_source_ns: Option<i64>,
    /// The frame's time, which no report kept may be ahead of.
    frame_ns: i64,
    evaluated_at: Option<i64>,
    frames_raw: u64,
    enters: u64,
    exits: u64,
    refused_capacity: u64,
    /// Reports the table refused for room since the frame began.
    frame_refused_capacity: u32,
    frame_stats: RawFrameStats,
    columns: RawColumns,
    /// Reports stamped ahead of the frame (at their source or on arrival), left out of the picture.
    refused_future: u64,
    injected_refusals: u64,
    inject: bool,
    log: Vec<RawFallbackChange>,
    log_overflow: u64,
    frame_no: u64,
    /// The block policies of the frame's raw targets (symbol only), kept for the declutter pass.
    pub(crate) policies: Vec<oa_display::core::traffic::TrafficBlockPolicy>,
}

/// The causes in the order a state numbers them.
const CAUSES: [RawFallbackCause; 7] = [
    RawFallbackCause::AllReportsRefused,
    RawFallbackCause::OutputStale,
    RawFallbackCause::TrackerFault,
    RawFallbackCause::ReportsDropped,
    RawFallbackCause::OutputUnbuildable,
    RawFallbackCause::Recovered,
    RawFallbackCause::ModeChanged,
];

/// Appends a build error by its place in [`RECOVERABLE_BUILD_ERRORS`], the only fixed texts.
fn error_encode(enc: &mut Enc, error: Option<&'static str>) {
    option_encode(enc, error, |e, text| {
        let at = RECOVERABLE_BUILD_ERRORS.iter().position(|t| *t == text);
        e.usize(at.unwrap_or(RECOVERABLE_BUILD_ERRORS.len()));
    });
}

fn error_decode(dec: &mut Dec<'_>) -> Result<Option<&'static str>, CodecError> {
    option_decode(dec, |d| {
        let at = d.usize()?;
        let text = RECOVERABLE_BUILD_ERRORS.get(at).copied();
        text.ok_or(CodecError::BadValue("raw.error"))
    })
}

/// Appends the newest report of each address.
fn obs_encode(obs: &[RawObs], enc: &mut Enc) {
    enc.usize(obs.len());
    for report in obs {
        let RawObs {
            addr,
            t_ms,
            lat_e7,
            lon_e7,
        } = *report;
        enc.u32(addr);
        enc.u32(t_ms);
        enc.i32(lat_e7);
        enc.i32(lon_e7);
    }
}

/// Appends the changes of picture.
fn log_encode(log: &[RawFallbackChange], enc: &mut Enc) {
    enc.usize(log.len());
    for change in log {
        let RawFallbackChange {
            time_ns,
            frame,
            to_raw,
            cause,
            error,
        } = *change;
        enc.i64(time_ns);
        enc.u64(frame);
        enc.bool(to_raw);
        let at = CAUSES.iter().position(|c| *c == cause);
        enc.usize(at.unwrap_or(CAUSES.len()));
        error_encode(enc, error);
    }
}

/// Reads what [`log_encode`] wrote.
fn log_decode(log: &mut Vec<RawFallbackChange>, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    log.clear();
    for _ in 0..dec.len(LOG_CAPACITY, "raw.log")? {
        let (time_ns, frame, to_raw) = (dec.i64()?, dec.u64()?, dec.bool()?);
        let cause = CAUSES.get(dec.usize()?).copied();
        log.push(RawFallbackChange {
            time_ns,
            frame,
            to_raw,
            cause: cause.ok_or(CodecError::BadValue("raw.cause"))?,
            error: error_decode(dec)?,
        });
    }
    Ok(())
}

fn opt_ns_encode(enc: &mut Enc, ns: Option<i64>) {
    option_encode(enc, ns, Enc::i64);
}

fn opt_ns_decode(dec: &mut Dec<'_>) -> Result<Option<i64>, CodecError> {
    option_decode(dec, |d| d.i64())
}

impl RawFallback {
    /// Appends the table and the decision (a session's state). Not written: the columns and the
    /// block policies, which each raw frame builds again before it reads them.
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let RawFallback {
            obs,
            base_ns,
            capacity: _,
            active,
            streak,
            frame_refused,
            frame_accepted,
            frame_fault,
            duplicates,
            late,
            held,
            faults,
            frame_offered,
            frame_unexplained,
            carry_offered,
            carry_unexplained,
            carry_accepted,
            fused_offered_adsb,
            fused_offered_plots,
            fused_unexplained_adsb,
            fused_unexplained_plots,
            fused_drill_dropped,
            short_ring,
            short_at,
            frame_short,
            episode_error,
            unexplained,
            offered,
            unexplained_moved,
            max_frame_unexplained,
            build_faults,
            inject_drop_every,
            drop_seen,
            dropped_silently,
            silent_drop,
            inject_build,
            unaccepted_since_ns,
            frame_first_unaccepted_ns,
            last_report_ns,
            newest_raw_ns,
            newest_source_ns,
            frame_ns,
            evaluated_at,
            frames_raw,
            enters,
            exits,
            refused_capacity,
            frame_refused_capacity,
            frame_stats,
            columns: _,
            refused_future,
            injected_refusals,
            inject,
            log,
            log_overflow,
            frame_no,
            policies: _,
        } = self;
        obs_encode(obs, enc);
        for ns in [
            base_ns,
            unaccepted_since_ns,
            frame_first_unaccepted_ns,
            newest_raw_ns,
            newest_source_ns,
            evaluated_at,
        ] {
            opt_ns_encode(enc, *ns);
        }
        for flag in [
            active,
            frame_fault,
            frame_short,
            silent_drop,
            inject_build,
            inject,
        ] {
            enc.bool(*flag);
        }
        let RawFrameStats {
            not_shown,
            stale,
            conflicting,
            refused_capacity: stats_refused,
        } = frame_stats;
        for count in [
            streak,
            frame_refused,
            frame_accepted,
            frame_offered,
            frame_unexplained,
            carry_offered,
            carry_unexplained,
            carry_accepted,
            max_frame_unexplained,
            inject_drop_every,
            frame_refused_capacity,
            not_shown,
            stale,
            conflicting,
            stats_refused,
        ]
        .into_iter()
        .chain(&unexplained_moved.0)
        {
            enc.u32(*count);
        }
        for count in [
            duplicates,
            late,
            held,
            faults,
            fused_offered_adsb,
            fused_offered_plots,
            fused_unexplained_adsb,
            fused_unexplained_plots,
            fused_drill_dropped,
            unexplained,
            offered,
            build_faults,
            drop_seen,
            dropped_silently,
            frames_raw,
            enters,
            exits,
            refused_capacity,
            refused_future,
            injected_refusals,
            log_overflow,
            frame_no,
        ] {
            enc.u64(*count);
        }
        for short in short_ring {
            enc.bool(*short);
        }
        enc.usize(*short_at);
        enc.i64(*last_report_ns);
        enc.i64(*frame_ns);
        error_encode(enc, *episode_error);
        log_encode(log, enc);
    }

    /// Reads what [`RawFallback::encode`] wrote into a table of the same room.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.obs.clear();
        for _ in 0..dec.len(self.capacity, "raw.obs")? {
            self.obs.push(RawObs {
                addr: dec.u32()?,
                t_ms: dec.u32()?,
                lat_e7: dec.i32()?,
                lon_e7: dec.i32()?,
            });
        }
        self.base_ns = opt_ns_decode(dec)?;
        self.unaccepted_since_ns = opt_ns_decode(dec)?;
        self.frame_first_unaccepted_ns = opt_ns_decode(dec)?;
        self.newest_raw_ns = opt_ns_decode(dec)?;
        self.newest_source_ns = opt_ns_decode(dec)?;
        self.evaluated_at = opt_ns_decode(dec)?;
        for flag in [
            &mut self.active,
            &mut self.frame_fault,
            &mut self.frame_short,
            &mut self.silent_drop,
            &mut self.inject_build,
            &mut self.inject,
        ] {
            *flag = dec.bool()?;
        }
        for count in [
            &mut self.streak,
            &mut self.frame_refused,
            &mut self.frame_accepted,
            &mut self.frame_offered,
            &mut self.frame_unexplained,
            &mut self.carry_offered,
            &mut self.carry_unexplained,
            &mut self.carry_accepted,
            &mut self.max_frame_unexplained,
            &mut self.inject_drop_every,
            &mut self.frame_refused_capacity,
            &mut self.frame_stats.not_shown,
            &mut self.frame_stats.stale,
            &mut self.frame_stats.conflicting,
            &mut self.frame_stats.refused_capacity,
        ]
        .into_iter()
        .chain(&mut self.unexplained_moved.0)
        {
            *count = dec.u32()?;
        }
        for count in [
            &mut self.duplicates,
            &mut self.late,
            &mut self.held,
            &mut self.faults,
            &mut self.fused_offered_adsb,
            &mut self.fused_offered_plots,
            &mut self.fused_unexplained_adsb,
            &mut self.fused_unexplained_plots,
            &mut self.fused_drill_dropped,
            &mut self.unexplained,
            &mut self.offered,
            &mut self.build_faults,
            &mut self.drop_seen,
            &mut self.dropped_silently,
            &mut self.frames_raw,
            &mut self.enters,
            &mut self.exits,
            &mut self.refused_capacity,
            &mut self.refused_future,
            &mut self.injected_refusals,
            &mut self.log_overflow,
            &mut self.frame_no,
        ] {
            *count = dec.u64()?;
        }
        for short in &mut self.short_ring {
            *short = dec.bool()?;
        }
        self.short_at = dec.usize()?;
        self.last_report_ns = dec.i64()?;
        self.frame_ns = dec.i64()?;
        self.episode_error = error_decode(dec)?;
        log_decode(&mut self.log, dec)
    }

    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            // Reserved but not touched: a page counts once a report lands on it.
            obs: Vec::with_capacity(capacity),
            // The log holds at most LOG_CAPACITY changes; reserving it whole keeps its size
            // fixed instead of doubling as the first changes arrive.
            log: Vec::with_capacity(LOG_CAPACITY),
            capacity,
            ..Self::default()
        }
    }

    /// Starts the frame at `time_ns`: the per-frame counts are zero.
    pub(crate) fn begin_frame(&mut self, time_ns: i64) {
        self.frame_ns = time_ns;
        self.frame_refused = 0;
        self.frame_accepted = std::mem::take(&mut self.carry_accepted);
        self.frame_fault = false;
        self.frame_offered = std::mem::take(&mut self.carry_offered);
        self.frame_unexplained = std::mem::take(&mut self.carry_unexplained);
        self.frame_refused_capacity = 0;
        self.frame_first_unaccepted_ns = None;
        self.frame_no = self.frame_no.saturating_add(1);
    }

    /// Notes a position report, as `(source time, arrival time, latitude, longitude)`, as it
    /// arrives and before the tracker sees it. Every clock of the failure decision, and the age
    /// that keeps a report in the picture, is the arrival time, so a report stamped at its source
    /// long before it arrived moves none of them. A report stamped ahead of the frame, at its
    /// source or on arrival, is counted and left out: it sets no time and is never drawn. True when the drill makes the tracker refuse it (counted) or drop it silently.
    pub(crate) fn note_report(&mut self, addr: u32, at: (i64, i64, i32, i32)) -> bool {
        let (source_ns, t_ns, lat_e7, lon_e7) = at;
        self.last_report_ns = t_ns;
        self.silent_drop = false;
        if source_ns > self.frame_ns || t_ns > self.frame_ns {
            self.refused_future += 1;
        } else {
            self.newest_source_ns = Some(
                self.newest_source_ns
                    .map_or(source_ns, |n| n.max(source_ns)),
            );
            self.keep_report(addr, t_ns, lat_e7, lon_e7);
        }
        if self.inject {
            self.injected_refusals += 1;
        }
        self.inject || self.drops_this_report()
    }

    /// Whether the drill drops this report silently: every `inject_drop_every`th one offered.
    fn drops_this_report(&mut self) -> bool {
        if self.inject_drop_every == 0 {
            return false;
        }
        self.drop_seen += 1;
        let drop = self.drop_seen % u64::from(self.inject_drop_every) == 0;
        self.dropped_silently += u64::from(drop);
        self.silent_drop = drop;
        drop
    }

    /// The report just noted was dropped silently by the drill.
    pub(crate) fn last_was_silent_drop(&self) -> bool {
        self.silent_drop && !self.inject
    }

    fn keep_report(&mut self, addr: u32, t_ns: i64, lat_e7: i32, lon_e7: i32) {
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
                    self.frame_refused_capacity = self.frame_refused_capacity.saturating_add(1);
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

    #[cfg(test)]
    fn row_time_ns(&self, o: &RawObs) -> i64 {
        self.base_ns
            .unwrap_or(0)
            .saturating_add(i64::from(o.t_ms) * 1_000_000)
    }

    /// Notes what the tracker did with the report just noted. Only a refusal that is the tracker
    /// failing to take a report it should have taken counts toward a failure; duplicates, late
    /// reports and time-held reports are counted apart and count toward none.
    pub(crate) fn note_offered(&mut self, offer: Offer) {
        self.frame_offered = self.frame_offered.saturating_add(1);
        match offer {
            Offer::Taken => self.frame_accepted = self.frame_accepted.saturating_add(1),
            Offer::Refused => {
                self.frame_refused = self.frame_refused.saturating_add(1);
                let at = self.last_report_ns;
                let first = self.frame_first_unaccepted_ns.map_or(at, |f| f.min(at));
                self.frame_first_unaccepted_ns = Some(first);
            }
            Offer::Duplicate => self.duplicates += 1,
            Offer::Late => self.late += 1,
            Offer::Held => self.held += 1,
        }
    }

    /// Notes that the tracker neither took the report just offered nor counted any reason for
    /// leaving it.
    pub(crate) fn note_unexplained(&mut self) {
        self.frame_unexplained = self.frame_unexplained.saturating_add(1);
    }

    /// Takes in what the radar fusion's ledger gained in the frame just advanced: the plots offered
    /// (the ADS-B reports are offered, and counted, one by one) and the reports of either kind that
    /// ended in no counted disposition. They count in the next frame, on the one rule.
    pub(crate) fn note_fused_frame(&mut self, step: &crate::radar_fusion::LedgerStep) {
        let small = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        self.carry_offered = self.carry_offered.saturating_add(small(step.plots_offered));
        self.carry_accepted = self
            .carry_accepted
            .saturating_add(small(step.plots_applied));
        self.carry_unexplained = self
            .carry_unexplained
            .saturating_add(small(step.adsb_unexplained))
            .saturating_add(small(step.plots_unexplained));
        self.fused_offered_adsb += step.adsb_offered;
        self.fused_offered_plots += step.plots_offered;
        self.fused_unexplained_adsb += step.adsb_unexplained;
        self.fused_unexplained_plots += step.plots_unexplained;
        self.fused_drill_dropped += step.drill_dropped;
    }

    /// Ends the frame's offers: the shortfall that no counted reason explains is held or it is not.
    fn settle_shortfall(&mut self) {
        self.offered += u64::from(self.frame_offered);
        self.unexplained += u64::from(self.frame_unexplained);
        self.max_frame_unexplained = self.max_frame_unexplained.max(self.frame_unexplained);
        let short = self.frame_unexplained >= PARTIAL_MIN_UNEXPLAINED
            && u64::from(self.frame_unexplained) * 1000
                >= u64::from(self.frame_offered) * PARTIAL_MIN_PERMILLE;
        self.frame_short = short;
        let at = self.short_at % self.short_ring.len();
        if let Some(slot) = self.short_ring.get_mut(at) {
            *slot = short;
        }
        self.short_at = self.short_at.wrapping_add(1);
    }

    /// Notes which other counters the unexplained report just noted moved.
    pub(crate) fn note_unexplained_moved(&mut self, moved: &[bool; MOVED_SLOTS]) {
        for (count, &did) in self.unexplained_moved.0.iter_mut().zip(moved) {
            *count = count.saturating_add(u32::from(did));
        }
    }

    /// Per other counter, the reports no disposition counter explained that moved it.
    #[must_use]
    pub fn unexplained_moved(&self) -> &[u32; MOVED_SLOTS] {
        &self.unexplained_moved.0
    }

    /// Notes that the tracker failed in this frame (a panic while it applied a report). The frame
    /// is the raw picture, whatever else it saw.
    pub(crate) fn note_fault(&mut self) {
        self.frame_fault = true;
        self.faults += 1;
    }

    /// Ends the frame's reports: one the tracker took clears the clock of the stale output, and
    /// only a frame in which it took none starts it. A late or duplicate report refused after
    /// accepted ones in the frame therefore starts nothing.
    fn settle_unaccepted_since(&mut self) {
        if self.frame_accepted >= 1 {
            self.unaccepted_since_ns = None;
        } else if let Some(at) = self.frame_first_unaccepted_ns {
            self.unaccepted_since_ns.get_or_insert(at);
        }
    }

    /// Makes the tracker refuse every report from now on, as a failed tracker would (a drill; the
    /// reports are still kept for the raw picture).
    pub(crate) fn set_injected_failure(&mut self, on: bool) {
        self.inject = on;
    }

    /// Makes the tracker silently drop one report in `every` from now on (a drill of a partial
    /// failure: dropped before the tracker counts anything; 0 stops it). The reports are still
    /// kept for the raw picture.
    pub(crate) fn set_injected_drop(&mut self, every: u32) {
        self.inject_drop_every = every;
    }

    /// Makes the frame's tracker output unbuildable while `on` (a drill).
    pub(crate) fn set_injected_build_failure(&mut self, on: bool) {
        self.inject_build = on;
    }

    pub(crate) fn injects_build_failure(&self) -> bool {
        self.inject_build
    }

    /// The frame's tracker output could not be built (`error`, a fixed text). Counted always. A
    /// frame that was to show tracks (`asked_for_tracks`) is the raw picture, whatever the decision
    /// before it was, and the log keeps the first `error` of the picture; a frame the mode
    /// withheld stays what it was. Called at most once per frame, after [`Self::evaluate`].
    pub(crate) fn note_build_failure(
        &mut self,
        time_ns: i64,
        asked_for_tracks: bool,
        error: &'static str,
    ) {
        self.build_faults += 1;
        if !asked_for_tracks && !self.active {
            return;
        }
        self.streak = 0;
        if self.active {
            if self.episode_error.is_none() {
                self.episode_error = Some(error);
                if let Some(entry) = self.log.iter_mut().rev().find(|c| c.to_raw) {
                    entry.error.get_or_insert(error);
                }
            }
        } else {
            self.episode_error = Some(error);
            self.change(time_ns, true, RawFallbackCause::OutputUnbuildable);
            self.frames_raw += 1;
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Whether the tracker is failing at this frame, whether or not a raw picture is drawn: a
    /// console that shows no surveillance draws none.
    pub(crate) fn tracker_failing(&self, time_ns: i64) -> bool {
        self.active || self.failure(time_ns).is_some()
    }

    /// The frame's decision. Done once per frame time; a second call returns the same answer.
    pub(crate) fn evaluate(&mut self, time_ns: i64, enabled: bool) -> bool {
        if self.evaluated_at == Some(time_ns) {
            return self.active;
        }
        self.evaluated_at = Some(time_ns);
        self.settle_unaccepted_since();
        self.settle_shortfall();
        if !enabled {
            if self.active {
                self.change(time_ns, false, RawFallbackCause::ModeChanged);
            }
            self.prune(time_ns);
            return false;
        }
        // A frame that is short is not healthy, whatever the last few frames were: recovery needs
        // the stated frames in a row that are not short.
        let cause = self.failure(time_ns);
        let healthy = cause.is_none() && !self.frame_short && self.frame_accepted >= 1;
        let cause = cause.or_else(|| {
            self.shortfall_held()
                .then_some(RawFallbackCause::ReportsDropped)
        });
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
        if self.frame_fault {
            return Some(RawFallbackCause::TrackerFault);
        }
        if self.frame_refused >= FAIL_MIN_OFFERED && self.frame_accepted == 0 {
            return Some(RawFallbackCause::AllReportsRefused);
        }
        if self.output_is_stale(time_ns) {
            return Some(RawFallbackCause::OutputStale);
        }
        None
    }

    /// Whether [`PARTIAL_HOLD_FRAMES`] of the last [`PARTIAL_WINDOW_FRAMES`] frames were short.
    fn shortfall_held(&self) -> bool {
        self.short_ring.iter().filter(|&&short| short).count() >= PARTIAL_HOLD_FRAMES as usize
    }

    fn output_is_stale(&self, time_ns: i64) -> bool {
        let (Some(newest), Some(since)) = (self.newest_raw_ns, self.unaccepted_since_ns) else {
            return false;
        };
        let arriving = time_ns.saturating_sub(newest) <= STALE_LIMIT_NS;
        arriving && newest.saturating_sub(since) >= STALE_LIMIT_NS
    }

    fn change(&mut self, time_ns: i64, to_raw: bool, cause: RawFallbackCause) {
        self.active = to_raw;
        self.streak = 0;
        if !to_raw {
            self.episode_error = None;
        }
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
                error: if to_raw { self.episode_error } else { None },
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

    /// The age of the newest report's source stamp at `time_ns`, ns; none before any report.
    pub(crate) fn newest_age_ns(&self, time_ns: i64) -> Option<i64> {
        self.newest_source_ns
            .map(|n| time_ns.saturating_sub(n).max(0))
    }

    /// Rebuilds the reducer's columns from the kept reports, in address order, in place.
    pub(crate) fn fill_columns(&mut self) {
        let base = self.base_ns.unwrap_or(0);
        let c = &mut self.columns;
        c.t_ns.clear();
        c.addr.clear();
        c.lat_e7.clear();
        c.lon_e7.clear();
        for o in &self.obs {
            c.t_ns
                .push(base.saturating_add(i64::from(o.t_ms) * 1_000_000));
            c.addr.push(o.addr);
            c.lat_e7.push(o.lat_e7);
            c.lon_e7.push(o.lon_e7);
        }
        let n = c.addr.len();
        c.alt_ft.clear();
        c.alt_ft.resize(n, oa_display::core::traffic::NO_ALT);
        c.unknown_u16.clear();
        c.unknown_u16.resize(n, oa_display::core::traffic::NO_U16);
    }

    /// The columns [`Self::fill_columns`] built.
    pub(crate) fn columns(&self) -> oa_scope_replay::raw::RawObservationColumns<'_> {
        let c = &self.columns;
        oa_scope_replay::raw::RawObservationColumns {
            t_ns: &c.t_ns,
            addr: &c.addr,
            lat_e7: &c.lat_e7,
            lon_e7: &c.lon_e7,
            alt_ft: &c.alt_ft,
            gs_dkt: &c.unknown_u16,
            track_ddeg: &c.unknown_u16,
        }
    }

    /// The reducer's columns, for the memory account.
    pub(crate) fn column_vecs(&self) -> &RawColumns {
        &self.columns
    }

    /// The kept reports as `(address, time ns, latitude, longitude)`, by address. The time is
    /// rounded down to the millisecond.
    #[cfg(test)]
    pub(crate) fn observations(&self) -> impl Iterator<Item = (u32, i64, i32, i32)> + '_ {
        self.obs
            .iter()
            .map(|o| (o.addr, self.row_time_ns(o), o.lat_e7, o.lon_e7))
    }

    /// Reports the table refused for room in this frame.
    pub(crate) fn frame_refused_capacity(&self) -> u32 {
        self.frame_refused_capacity
    }

    /// Records what the frame's reducer left out.
    pub(crate) fn set_frame_stats(&mut self, stats: RawFrameStats) {
        self.frame_stats = stats;
    }

    pub(crate) fn rows_for_accounting(&self) -> (&Vec<RawObs>, &Vec<RawFallbackChange>) {
        (&self.obs, &self.log)
    }

    /// The session time of the frame the picture was last evaluated for.
    #[must_use]
    pub fn frame_ns(&self) -> i64 {
        self.frame_ns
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
            refused_future: self.refused_future,
            frame: self.frame_stats,
            duplicates: self.duplicates,
            late: self.late,
            held: self.held,
            faults: self.faults,
            injected_refusals: self.injected_refusals,
            offered: self.offered,
            unexplained: self.unexplained,
            max_frame_unexplained: self.max_frame_unexplained,
            dropped_silently: self.dropped_silently,
            fused_offered_adsb: self.fused_offered_adsb,
            fused_offered_plots: self.fused_offered_plots,
            fused_unexplained_adsb: self.fused_unexplained_adsb,
            fused_unexplained_plots: self.fused_unexplained_plots,
            fused_drill_dropped: self.fused_drill_dropped,
            build_faults: self.build_faults,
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
    /// Reports stamped ahead of the frame, left out of the picture.
    pub refused_future: u64,
    /// What the last raw frame left out.
    pub frame: RawFrameStats,
    /// Reports the tracker dropped as duplicates, as late and as held by its time gate: counted
    /// apart, and none of them is a refusal that counts toward a failure.
    pub duplicates: u64,
    pub late: u64,
    pub held: u64,
    /// Frames in which the tracker failed (a panic while it applied a report).
    pub faults: u64,
    /// Reports the drill made the tracker refuse.
    pub injected_refusals: u64,
    /// Reports offered to the tracker, those of them it neither took nor counted a reason for, and
    /// the most of those in one frame (0 in normal running, OA-DSP-146).
    pub offered: u64,
    pub unexplained: u64,
    pub max_frame_unexplained: u32,
    /// Reports the drill dropped silently inside the tracker path.
    pub dropped_silently: u64,
    /// Under the radar fusion, by kind, the reports it took in, and those of them that ended in no
    /// counted disposition (a part of `unexplained`), and the reports the drill dropped in it.
    pub fused_offered_adsb: u64,
    pub fused_offered_plots: u64,
    pub fused_unexplained_adsb: u64,
    pub fused_unexplained_plots: u64,
    pub fused_drill_dropped: u64,
    /// Frames whose tracker output could not be built, drawn as the raw picture.
    pub build_faults: u64,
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
        f.begin_frame(t * S);
        for k in 0..offered {
            f.note_report(k + 1, (t * S, t * S, 0, 0));
            f.note_offered(if k < accepted {
                Offer::Taken
            } else {
                Offer::Refused
            });
        }
        f.evaluate(t * S, true)
    }

    /// One frame at second `t` with `offered` reports of which `unexplained` moved no counter of
    /// the tracker and the rest were taken.
    fn short_frame(f: &mut RawFallback, t: i64, offered: u32, unexplained: u32) -> bool {
        f.begin_frame(t * S);
        for k in 0..offered {
            f.note_report(k + 1, (t * S, t * S, 0, 0));
            if k < unexplained {
                f.note_unexplained();
                f.note_offered(Offer::Refused);
            } else {
                f.note_offered(Offer::Taken);
            }
        }
        f.evaluate(t * S, true)
    }

    /// Runs one frame per letter, `S` a short frame and `o` an ordinary one, from second 1; the
    /// seconds at which the picture changed and whether it is in force at the end.
    fn run_pattern(f: &mut RawFallback, pattern: &str) -> Vec<i64> {
        let mut changes = Vec::new();
        for (k, c) in pattern.chars().enumerate() {
            let t = i64::try_from(k).unwrap() + 1;
            let before = f.is_active();
            let after = short_frame(f, t, 100, if c == 'S' { 10 } else { 0 });
            if before != after {
                changes.push(t);
            }
        }
        changes
    }

    // The shortfall trips it when 3 of the last 5 frames are short, on the 3rd short frame: 2 of 5
    // do not, and neither does a third short frame 5 or more frames after the first.
    // REQ: OA-DSP-146
    #[test]
    fn three_short_frames_of_the_last_five_trip_it_on_the_third_and_two_of_five_do_not() {
        assert_eq!((PARTIAL_HOLD_FRAMES, PARTIAL_WINDOW_FRAMES), (3, 5));
        for (pattern, trips) in [
            ("SSooo", None),
            ("SoSoo", None),
            ("SSS", Some(3)),
            ("SSoS", Some(4)),
            ("SoSoS", Some(5)),
            ("SooSS", Some(5)),
            ("SoooSS", None),
            ("SooooSoooSoooS", None),
            ("SSooooS", None),
        ] {
            let mut f = RawFallback::new(100);
            let changes = run_pattern(&mut f, pattern);
            assert_eq!(changes.first().copied(), trips, "{pattern}");
            if trips.is_some() {
                assert_eq!(f.log()[0].cause, RawFallbackCause::ReportsDropped);
            } else {
                assert!(f.log().is_empty(), "{pattern}");
            }
        }
    }

    // Alternating short and ordinary frames neither return from the picture nor escape being
    // detected: the picture is entered on the 3rd short frame and a run of them never leaves it,
    // because every short frame starts the count of frames that are not short again.
    // REQ: OA-DSP-146
    #[test]
    fn alternating_short_and_ordinary_frames_neither_recover_nor_escape_detection() {
        let mut f = RawFallback::new(100);
        let changes = run_pattern(&mut f, &"So".repeat(40));
        assert_eq!(changes, [5]);
        assert!(f.is_active());
        // Nine ordinary frames then a short one never reach the tenth.
        let mut f = RawFallback::new(100);
        let changes = run_pattern(&mut f, &format!("SSS{}", "oooooooooS".repeat(4)));
        assert_eq!(changes, [3]);
        // Ten ordinary frames in a row leave it, on the tenth.
        let changes = run_pattern(&mut f, &"o".repeat(10));
        assert_eq!(changes.len(), 1);
        assert!(!f.is_active());
    }

    // A frame is short at exactly PARTIAL_MIN_UNEXPLAINED unexplained reports and not at one fewer,
    // and at exactly PARTIAL_MIN_PERMILLE thousandths of its offers and not under.
    // REQ: OA-DSP-146
    #[test]
    fn a_frame_is_short_at_the_stated_count_and_percent_and_not_one_under_either() {
        let held = i64::from(PARTIAL_HOLD_FRAMES);
        let run = |offered: u32, unexplained: u32| {
            let mut f = RawFallback::new(1000);
            (1..=held).fold(false, |_, t| short_frame(&mut f, t, offered, unexplained))
        };
        assert!(run(100, PARTIAL_MIN_UNEXPLAINED));
        assert!(!run(100, PARTIAL_MIN_UNEXPLAINED - 1));
        // 5 reports in 500 are exactly 1%; in 501 they are under it. Of 1,250 offers, 13 are short and 12 are not.
        assert_eq!(PARTIAL_MIN_PERMILLE, 10);
        assert!(run(500, 5));
        assert!(!run(501, 5));
        assert!(run(1250, 13));
        assert!(!run(1250, 12));
        assert!(run(600, 6));
        assert!(!run(601, 6));
    }

    // The tracker's counted reasons are not a shortfall: frames of duplicates, late and held reports
    // and refusals that are counted never trip it however many there are, and the counts show none.
    // REQ: OA-DSP-146
    #[test]
    fn reports_with_a_counted_reason_are_never_a_shortfall() {
        let mut f = RawFallback::new(100);
        for t in 1..=30 {
            f.begin_frame(t * S);
            for k in 0..60 {
                f.note_report(k + 1, (t * S, t * S, 0, 0));
                f.note_offered(match k % 4 {
                    0 => Offer::Duplicate,
                    1 => Offer::Late,
                    2 => Offer::Held,
                    _ => Offer::Taken,
                });
            }
            assert!(!f.evaluate(t * S, true));
        }
        let c = f.counts();
        assert_eq!(
            (c.unexplained, c.max_frame_unexplained, c.offered),
            (0, 0, 1800)
        );
    }

    // Tracks come back on the tenth healthy frame after a partial failure, as after a full one, and
    // a frame still short does not count.
    // REQ: OA-DSP-146
    #[test]
    fn it_returns_from_a_partial_failure_on_the_recovery_frame() {
        let mut f = RawFallback::new(100);
        for t in 1..=i64::from(PARTIAL_HOLD_FRAMES) {
            short_frame(&mut f, t, 100, 10);
        }
        assert!(f.is_active());
        let mut t = 10;
        assert!(short_frame(&mut f, t, 100, 10));
        for _ in 1..RECOVERY_FRAMES {
            t += 1;
            assert!(short_frame(&mut f, t, 100, 0), "frame {t}");
        }
        t += 1;
        assert!(!short_frame(&mut f, t, 100, 0));
        assert_eq!(
            f.log().last().map(|c| c.cause),
            Some(RawFallbackCause::Recovered)
        );
    }

    // A frame the mode withheld that cannot be built is counted and does not enter the picture; one
    // that was to show tracks keeps the first error of the picture in its log entry, also when the
    // picture was entered for another cause.
    // REQ: OA-DSP-146
    #[test]
    fn a_withheld_frame_is_counted_and_the_log_keeps_the_first_error_of_the_picture() {
        let mut f = RawFallback::new(100);
        assert!(!frame(&mut f, 1, 10, 10));
        f.note_build_failure(S, false, "tracker output lost work");
        assert!(!f.is_active());
        assert_eq!(
            (f.counts().build_faults, f.counts().enters, f.log().len()),
            (1, 0, 0)
        );
        assert!(frame(&mut f, 2, 10, 0));
        f.note_build_failure(2 * S, true, "current track capacity exhausted");
        f.note_build_failure(2 * S, true, "dropped track count overflow");
        assert_eq!(f.log().len(), 1);
        assert_eq!(f.log()[0].cause, RawFallbackCause::AllReportsRefused);
        assert_eq!(f.log()[0].error, Some("current track capacity exhausted"));
        let mut f = RawFallback::new(100);
        f.note_build_failure(S, true, "tracker output lost work");
        f.note_build_failure(2 * S, true, "dropped track count overflow");
        assert_eq!(f.log()[0].error, Some("tracker output lost work"));
        assert_eq!(f.counts().build_faults, 2);
    }

    // A frame whose output cannot be built is the raw picture: counted, logged once with its cause,
    // held until the recovery frames pass, and a second failed frame in force logs nothing new.
    // REQ: OA-DSP-146
    #[test]
    fn an_unbuildable_output_steps_down_is_counted_and_returns_on_the_recovery_frame() {
        let mut f = RawFallback::new(100);
        assert!(!frame(&mut f, 1, 10, 10));
        f.note_build_failure(S, true, "tracker output lost work");
        assert!(f.is_active());
        assert_eq!(f.log().len(), 1);
        assert_eq!(f.log()[0].cause, RawFallbackCause::OutputUnbuildable);
        assert_eq!(f.counts().frames_raw, 1);
        assert!(frame(&mut f, 2, 10, 10));
        f.note_build_failure(2 * S, true, "current track capacity exhausted");
        assert_eq!(
            (
                f.log().len(),
                f.counts().build_faults,
                f.counts().frames_raw
            ),
            (1, 2, 2)
        );
        let mut raw = true;
        for t in 3..=2 + i64::from(RECOVERY_FRAMES) {
            raw = frame(&mut f, t, 10, 10);
            if raw {
                assert!(t < 2 + i64::from(RECOVERY_FRAMES), "frame {t}");
            }
        }
        assert!(!raw);
        assert_eq!(
            f.log().last().map(|c| c.cause),
            Some(RawFallbackCause::Recovered)
        );
    }

    // REQ: OA-DSP-146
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

    // REQ: OA-DSP-146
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

    // REQ: OA-DSP-146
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

    // REQ: OA-DSP-146
    #[test]
    fn a_console_that_stops_showing_surveillance_ends_the_picture_and_logs_it() {
        let mut f = RawFallback::new(100);
        assert!(frame(&mut f, 1, 10, 0));
        f.begin_frame(2 * S);
        assert!(!f.evaluate(2 * S, false));
        assert!(!f.is_active());
        let last = f.log().last().copied().expect("a change");
        assert_eq!(
            (last.to_raw, last.cause),
            (false, RawFallbackCause::ModeChanged)
        );
        // Disabled and not active: nothing is logged.
        f.begin_frame(3 * S);
        assert!(!f.evaluate(3 * S, false));
        assert_eq!(f.log().len(), 2);
    }

    // REQ: OA-DSP-146
    #[test]
    fn a_stale_output_with_reports_arriving_trips_it_at_exactly_the_limit() {
        let mut f = RawFallback::new(100);
        f.begin_frame(0);
        f.note_report(1, (0, 0, 0, 0));
        f.note_offered(Offer::Taken);
        assert!(!f.evaluate(0, true));
        // Reports go on arriving and the tracker takes none: the first not taken is at 1 s.
        for t in 1..4 {
            f.begin_frame(t * S);
            f.note_report(1, (t * S, t * S, 0, 0));
            f.note_offered(Offer::Refused);
            assert!(!f.evaluate(t * S, true), "second {t}");
        }
        f.begin_frame(4 * S);
        f.note_report(1, (4 * S, 4 * S, 0, 0));
        f.note_offered(Offer::Refused);
        assert!(f.evaluate(4 * S, true));
        assert_eq!(f.log()[0].cause, RawFallbackCause::OutputStale);
    }

    // A report refused after accepted ones in the same frame starts no clock, however old its own
    // stamp, and the frame still counts toward the return.
    // REQ: OA-DSP-146
    #[test]
    fn a_refused_report_after_accepted_ones_starts_no_stale_clock_and_keeps_the_streak() {
        let mut f = RawFallback::new(100);
        let mixed = |f: &mut RawFallback, t: i64| {
            f.begin_frame(t * S);
            f.note_report(1, (t * S, t * S, 0, 0));
            f.note_offered(Offer::Taken);
            f.note_report(2, (t * S, t * S, 0, 0));
            f.note_offered(Offer::Refused);
            f.evaluate(t * S, true)
        };
        for t in 1..=12 {
            assert!(!mixed(&mut f, t), "second {t}");
        }
        assert!(frame(&mut f, 13, 10, 0));
        for t in 14..=22 {
            assert!(mixed(&mut f, t), "second {t}");
        }
        assert!(!mixed(&mut f, 23));
        assert_eq!(f.log().len(), 2);
    }

    /// A frame at `frame_ns` with one report, `(source, arrival)`, the tracker refused.
    fn refused_report(f: &mut RawFallback, frame_ns: i64, source_ns: i64, arrival_ns: i64) -> bool {
        f.begin_frame(frame_ns);
        f.note_report(1, (source_ns, arrival_ns, 0, 0));
        f.note_offered(Offer::Refused);
        f.evaluate(frame_ns, true)
    }

    // The newest arrival counts as arriving at exactly 3 s before the frame and not 1 ns earlier, and
    // the tracker has taken none for 3 s from exactly 3 s of arrivals and not 1 ns less. Source
    // stamps are not read.
    // REQ: OA-DSP-146
    #[test]
    fn the_stale_output_limits_are_exact_on_both_sides_and_read_arrival_times_only() {
        let trips = |newest: i64, frame: i64, source: i64| {
            let mut f = RawFallback::new(10);
            assert!(!refused_report(&mut f, 0, 0, 0));
            refused_report(&mut f, frame, source, newest)
        };
        // Arrived 3 s before the frame, 3 s after the first: both limits met.
        assert!(trips(3 * S, 6 * S, 3 * S));
        // The same with a source stamp far behind the arrival: nothing changes.
        assert!(trips(3 * S, 6 * S, 0));
        // 1 ns past arriving.
        assert!(!trips(3 * S, 6 * S + 1, 3 * S));
        // 1 ns short of 3 s of arrivals.
        assert!(!trips(3 * S - 1, 6 * S, 3 * S - 1));
    }

    // A report stamped ahead of the frame, at its source or on arrival, is counted and kept out: it
    // sets neither the newest time nor a row. One stamped at the frame time is kept.
    // REQ: OA-DSP-146
    #[test]
    fn a_report_stamped_ahead_of_the_frame_is_refused_counted_and_sets_no_time() {
        let mut f = RawFallback::new(10);
        f.begin_frame(10 * S);
        f.note_report(1, (10 * S + 1, 10 * S, 5, 5));
        f.note_report(2, (10 * S, 10 * S + 1, 6, 6));
        assert_eq!(f.counts().refused_future, 2);
        assert_eq!(f.observations().count(), 0);
        assert_eq!(f.newest_age_ns(10 * S), None);
        f.note_report(3, (10 * S, 10 * S, 7, 7));
        assert_eq!(f.counts().refused_future, 2);
        assert_eq!(f.observations().count(), 1);
        assert_eq!(f.newest_age_ns(10 * S), Some(0));
        assert_eq!(f.newest_raw_ns, Some(10 * S));
    }

    // Only a refusal that is the tracker failing to take a report counts. Five duplicates, late
    // reports or held reports in a frame, with none taken, trip nothing and start no clock; five
    // refusals do. Each kind is counted apart. A panic in the tracker trips the frame.
    // REQ: OA-DSP-146
    #[test]
    fn only_refusals_that_are_a_failure_to_take_count_toward_a_failure() {
        for offer in [Offer::Duplicate, Offer::Late, Offer::Held] {
            let mut f = RawFallback::new(100);
            for t in 1..=6 {
                f.begin_frame(t * S);
                for k in 0..FAIL_MIN_OFFERED + 1 {
                    f.note_report(k + 1, (t * S, t * S, 0, 0));
                    f.note_offered(offer);
                }
                assert!(!f.evaluate(t * S, true), "{offer:?} at {t}");
            }
            assert!(f.log().is_empty());
            let c = f.counts();
            let n = 6 * u64::from(FAIL_MIN_OFFERED + 1);
            assert_eq!(
                (c.duplicates, c.late, c.held),
                match offer {
                    Offer::Duplicate => (n, 0, 0),
                    Offer::Late => (0, n, 0),
                    _ => (0, 0, n),
                }
            );
        }
        let mut f = RawFallback::new(100);
        assert!(frame(&mut f, 1, FAIL_MIN_OFFERED, 0));
        let mut f = RawFallback::new(100);
        f.begin_frame(S);
        f.note_fault();
        assert!(f.evaluate(S, true));
        assert_eq!(f.log()[0].cause, RawFallbackCause::TrackerFault);
        assert_eq!(f.counts().faults, 1);
    }

    // The reducer's columns are rebuilt in place: the same reports give the same columns, and a
    // second fill reuses the room of the first, so a raw frame allocates nothing after the first.
    // REQ: OA-DSP-146
    #[test]
    fn the_reducer_columns_are_rebuilt_in_place_without_allocating() {
        let mut f = RawFallback::new(10);
        f.frame_ns = i64::MAX;
        f.note_report(7, (S, S, 7, 70));
        f.note_report(3, (2 * S, 2 * S, 3, 30));
        f.fill_columns();
        let c = f.columns();
        assert_eq!(c.addr, [3, 7]);
        assert_eq!(c.t_ns, [2 * S, S]);
        assert_eq!((c.lat_e7, c.lon_e7), (&[3, 7][..], &[30, 70][..]));
        assert_eq!(c.alt_ft, [oa_display::core::traffic::NO_ALT; 2]);
        assert_eq!(c.gs_dkt, [oa_display::core::traffic::NO_U16; 2]);
        let first = f.column_vecs().t_ns.as_ptr();
        f.fill_columns();
        assert_eq!(f.column_vecs().t_ns.as_ptr(), first);
        assert_eq!(f.columns().addr, [3, 7]);
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_first_report_after_a_long_gap_is_not_a_stale_output() {
        let mut f = RawFallback::new(100);
        f.begin_frame(0);
        f.note_report(1, (0, 0, 0, 0));
        f.note_offered(Offer::Taken);
        assert!(!f.evaluate(0, true));
        // 600 s of nothing, then a report the tracker only holds, then one it takes.
        f.begin_frame(600 * S);
        f.note_report(2, (600 * S, 600 * S, 0, 0));
        assert!(!f.evaluate(600 * S, true));
        f.begin_frame(601 * S);
        f.note_report(2, (601 * S, 601 * S, 0, 0));
        f.note_offered(Offer::Taken);
        assert!(!f.evaluate(601 * S, true));
    }

    // REQ: OA-DSP-146
    #[test]
    fn no_report_arriving_is_an_outage_and_not_a_tracking_failure() {
        let mut f = RawFallback::new(100);
        assert!(!frame(&mut f, 1, 10, 10));
        for t in 2..20 {
            f.begin_frame(t * S);
            assert!(!f.evaluate(t * S, true), "second {t}");
        }
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_table_keeps_the_newest_report_of_each_address_and_is_bounded() {
        let mut f = RawFallback::new(2);
        f.frame_ns = i64::MAX;
        f.note_report(5, (10 * MS, 10 * MS, 1, 1));
        f.note_report(5, (5 * MS, 5 * MS, 2, 2));
        f.note_report(5, (20 * MS, 20 * MS, 3, 3));
        f.note_report(7, (MS, MS, 4, 4));
        f.note_report(9, (MS, MS, 5, 5));
        let rows: Vec<(u32, i64, i32)> =
            f.observations().map(|(a, t, lat, _)| (a, t, lat)).collect();
        assert_eq!(rows, [(5, 20 * MS, 3), (7, MS, 4)]);
        assert_eq!(f.counts().refused_capacity, 1);
    }

    // REQ: OA-DSP-146
    #[test]
    fn a_report_is_refused_and_counted_only_while_the_drill_is_on_and_is_kept_either_way() {
        let mut f = RawFallback::new(10);
        f.frame_ns = i64::MAX;
        assert!(!f.note_report(1, (S, S, 0, 0)));
        f.set_injected_failure(true);
        assert!(f.note_report(2, (S, S, 0, 0)));
        assert!(f.note_report(3, (S, S, 0, 0)));
        f.set_injected_failure(false);
        assert!(!f.note_report(4, (S, S, 0, 0)));
        assert_eq!(f.counts().injected_refusals, 2);
        assert_eq!(f.observations().count(), 4);
    }

    // REQ: OA-DSP-146
    #[test]
    fn a_report_older_than_the_keep_time_is_dropped_and_the_age_line_still_reads_the_newest() {
        let mut f = RawFallback::new(10);
        f.begin_frame(KEEP_NS);
        f.note_report(1, (0, 0, 0, 0));
        f.note_report(2, (3 * S, 3 * S, 0, 0));
        f.note_offered(Offer::Taken);
        f.evaluate(KEEP_NS, true);
        assert_eq!(f.observations().count(), 2);
        f.begin_frame(KEEP_NS + 1);
        f.note_offered(Offer::Taken);
        f.evaluate(KEEP_NS + 1, true);
        assert_eq!(f.observations().count(), 1);
        assert_eq!(f.newest_age_ns(KEEP_NS + 1), Some(KEEP_NS + 1 - 3 * S));
        assert_eq!(f.newest_age_ns(0), Some(0));
    }

    // REQ: OA-DSP-146
    #[test]
    fn a_report_a_month_from_the_first_restarts_the_table_and_one_a_day_away_does_not() {
        let day = 86_400 * S;
        let mut f = RawFallback::new(10);
        f.frame_ns = i64::MAX;
        f.note_report(1, (100 * day, 100 * day, 1, 1));
        f.note_report(2, (101 * day, 101 * day, 2, 2));
        f.note_report(3, (99 * day, 99 * day, 3, 3));
        assert_eq!(f.observations().count(), 3);
        f.note_report(4, (131 * day, 131 * day, 4, 4));
        let rows: Vec<u32> = f.observations().map(|(a, ..)| a).collect();
        assert_eq!(rows, [4]);
        let (_, t, _, _) = f.observations().next().unwrap();
        assert_eq!(t, 131 * day);
    }

    // REQ: OA-DSP-146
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

    // REQ: OA-REG-097
    #[test]
    fn the_log_reserves_its_whole_size_so_its_accounted_bytes_never_change() {
        let mut f = RawFallback::new(10);
        let (_, log) = f.rows_for_accounting();
        let reserved = log.capacity();
        assert!(reserved >= LOG_CAPACITY);
        let mut t = 1;
        for _ in 0..(LOG_CAPACITY / 2 + 3) {
            assert!(frame(&mut f, t, 10, 0));
            t += 1;
            for _ in 0..RECOVERY_FRAMES {
                frame(&mut f, t, 10, 10);
                t += 1;
            }
        }
        assert_eq!(f.rows_for_accounting().1.capacity(), reserved);
    }
}
