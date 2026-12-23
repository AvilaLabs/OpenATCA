//! What the tracker applied to a track (OA-CA-090, OA-CA-092). Shell (B1).
//!
//! The 3 NM separation mode takes its evidence from here and from nowhere else: one record for
//! each report the tracker applied to a track's filter, and one when a track's filter is started
//! or restarted, after which what was applied before it is another filter's. With the radar
//! fusion the reports are applied inside it, and it keeps the records
//! ([`crate::shell::fusion::fusion_enable_applied`]); without it the session reads the tracker's
//! counters round each report it offers, with [`report_effect`].

use oa_track_core::types::{Measurement, TrackerStats, M_ALT_GEOMETRIC, NONE_I32};

/// Whether `m` carries a barometric altitude, the only kind the filter takes.
pub fn has_barometric_altitude(m: &Measurement) -> bool {
    m.alt_ft != NONE_I32 && m.flags & M_ALT_GEOMETRIC == 0
}

/// The source of an applied report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliedSource {
    /// A plot of the radar of this index in the site table.
    Radar(u16),
    /// A position report that was not a radar plot, of this tracker sensor number.
    Adsb(u16),
}

/// One report the tracker applied to a track. Plain data (A1); A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedReport {
    /// The track's key.
    pub key: u32,
    pub source: AppliedSource,
    /// The report's own time of applicability, not its receipt.
    pub at_ns: i64,
    /// The report's measured position, degrees times 1e7.
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// The report is marked as below the quality bar (`M_LOW_QUALITY`).
    pub low_quality: bool,
    /// The report carried a barometric altitude, which the filter took with it.
    pub has_alt: bool,
}

/// What happened to the tracks, in the order it happened. Plain data (A1); A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackChange {
    /// The filter of the track of `key` was started or restarted, or the key was given to another
    /// filter, at the report of time `at_ns`: a new incarnation of the track.
    Began { key: u32, at_ns: i64 },
    /// The tracker's clock stepped: every track's records are of another time.
    ClockStepped,
    /// A report was applied to the filter of a track.
    Applied(AppliedReport),
}

/// What one call of `tracker_update` did to the track of its report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportEffect {
    /// The clock stepped, or reports held for a step were applied with this one.
    pub stepped: bool,
    /// A filter was started or restarted, or moved to where a second report must confirm it.
    pub began: bool,
    /// The report was applied to the filter whole.
    pub applied: bool,
}

/// Reads the effect of one report from the tracker's counters before and after it. A track starts
/// (`started`), restarts while tentative (`init_implausible`, `init_window_expired`), restarts
/// confirmed (`resyncs`), or moves to a place it could not have flown to and is put back or not
/// (`moves_unconfirmed`, `moves_rolled_back`): each is a new incarnation. A report is applied whole
/// when the applied count moved with none of a restart, a move, an altitude rejection or a clock
/// step.
pub fn report_effect(before: &TrackerStats, after: &TrackerStats) -> ReportEffect {
    let stepped = after.time_steps != before.time_steps
        || after.time_steps_back != before.time_steps_back
        || after.time_held_applied != before.time_held_applied;
    let restarted = after.resyncs != before.resyncs
        || after.init_implausible != before.init_implausible
        || after.init_window_expired != before.init_window_expired
        || after.moves_unconfirmed != before.moves_unconfirmed
        || after.moves_alt_restarted != before.moves_alt_restarted
        || after.moves_rolled_back != before.moves_rolled_back;
    ReportEffect {
        stepped,
        began: restarted || after.started != before.started,
        applied: after.applied > before.applied
            && !restarted
            && !stepped
            && after.alt_rejected == before.alt_rejected,
    }
}
