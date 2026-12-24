//! What the tracker applied to a track (OA-CA-090, OA-CA-092). Shell (B1).
//!
//! The 3 NM separation mode takes its evidence from here and from nowhere else: one record for
//! each report the tracker applied to a track's filter, and one when a track's filter is started
//! or restarted, after which what was applied before it is another filter's. With the radar
//! fusion the reports are applied inside it, and it keeps the records
//! ([`crate::shell::fusion::fusion_enable_applied`]); without it the session reads the tracker's
//! counters round each report it offers, with [`report_effect`].

use oa_track_core::types::{Measurement, TrackerStats, M_ALT_GEOMETRIC, NONE_I32};

/// The barometric altitude a report carries, the only kind the filter takes, feet, and its vertical
/// rate, feet per minute; [`NONE_I32`] for none. Plain data (A1); A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportedAltitude {
    pub alt_ft: i32,
    pub vrate_fpm: i32,
}

impl ReportedAltitude {
    pub const NONE: Self = Self::feet(NONE_I32);

    /// An altitude with no rate.
    pub const fn feet(alt_ft: i32) -> Self {
        Self {
            alt_ft,
            vrate_fpm: NONE_I32,
        }
    }

    pub fn of(m: &Measurement) -> Self {
        let barometric = m.flags & M_ALT_GEOMETRIC == 0;
        Self {
            alt_ft: if barometric { m.alt_ft } else { NONE_I32 },
            vrate_fpm: m.vrate_fpm,
        }
    }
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
    /// What the report said of its altitude, which the filter took with it.
    pub altitude: ReportedAltitude,
}

/// What happened to the tracks, in the order it happened. Plain data (A1); A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackChange {
    /// The filter of the track of `key` was started or restarted, or the key was given to another
    /// filter, at the report of time `at_ns`: a new incarnation of the track.
    Began { key: u32, at_ns: i64 },
    /// The filter moved to where a second report must confirm it, or was put back: a new
    /// incarnation too, but what was said of the aircraft's altitude stands.
    Moved { key: u32, at_ns: i64 },
    /// The tracker's clock stepped: every track's records are of another time. `back`: it was
    /// ahead, and the tracks built on it were dropped.
    ClockStepped { back: bool },
    /// The track of an address took the altitude of a radar's plot of time `at_ns` that has no
    /// [`TrackChange::Applied`]: it does not name the aircraft, or it restarted the filter.
    Plotted { key: u32, at_ns: i64 },
    /// An ADS-B report the track took that has no [`TrackChange::Applied`]: it restarted the
    /// filter, moved it far or stepped the clock, or its altitude was refused, which is then none.
    Taken {
        key: u32,
        at_ns: i64,
        altitude: ReportedAltitude,
    },
    /// A report was applied to the filter of a track.
    Applied(AppliedReport),
}

// The fusion's record holds 32,768 of them in a session.
const _: () = assert!(core::mem::size_of::<TrackChange>() == 40);

/// What one call of `tracker_update` did to the track of its report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportEffect {
    /// The clock stepped, or reports held for a step were applied with this one.
    pub stepped: bool,
    /// The clock stepped back.
    pub stepped_back: bool,
    /// A filter was started or restarted, or moved to where a second report must confirm it.
    pub began: bool,
    /// It began only as a move that waits for a second report, or that was put back.
    pub moved: bool,
    /// The report was applied to the filter whole.
    pub applied: bool,
    /// The track took the report: applied, or restarted at it.
    pub taken: bool,
    /// The filter refused the report's altitude.
    pub altitude_refused: bool,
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
    let altitude_refused = after.alt_rejected != before.alt_rejected;
    ReportEffect {
        stepped,
        stepped_back: after.time_steps_back != before.time_steps_back,
        began: restarted || after.started != before.started,
        moved: restarted
            && after.started == before.started
            && after.resyncs == before.resyncs
            && after.init_implausible == before.init_implausible
            && after.init_window_expired == before.init_window_expired,
        applied: after.applied > before.applied && !restarted && !stepped && !altitude_refused,
        // With a step the count can be that of reports held for it, and this one too old after it.
        taken: (after.applied > before.applied || after.resyncs > before.resyncs)
            && after.late_window == before.late_window,
        altitude_refused,
    }
}
