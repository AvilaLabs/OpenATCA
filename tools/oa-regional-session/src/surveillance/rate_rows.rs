//! What the conflict alert was given for each aircraft at the last frame, beside the evidence it
//! came from: the tracker's rate and its deviation, the aircraft's own report, and the Mode A code
//! held. For the measurement of why a vertical rate is unknown (rows w4-21, w2-54). Built with the
//! `measure` feature only; it reads the state a frame leaves and changes nothing.
//!
//! Class: shell. A child of the surveillance module for its private tables.

use super::{own_rate_bound_fpm, reported_rate_outcome, Surveillance, UNTRACKED_CODE};
use super::{NO_IDENT, NO_IDENT_NS, UNTRACKED_CODE_AGE_NS};
use oa_ca::CaTrack;

/// One aircraft's row of the last conflict-alert cycle and what it was made from.
// A7.2: cold struct, one per aircraft of a measured frame.
#[derive(Clone, Copy, Debug)]
pub struct RateRow {
    /// The row as the cycle used it, its 95 % radius held to the cap.
    pub row: CaTrack,
    /// The tracker's vertical rate, ft/min, and the standard deviation of it, ft/s, whether or not
    /// the alert was told the rate; not a number for a track with no altitude.
    pub tracker_rate_fpm: f32,
    pub tracker_std_fps: f64,
    /// The rate the newest altitude report carried, whatever was made of it.
    pub reported_fpm: Option<i32>,
    /// What was made of that report (`rate_outcome_name`), for a row of unknown rate.
    pub outcome: Option<usize>,
    /// When the newest altitude was measured.
    pub altitude_ns: Option<i64>,
    /// The Mode A code held and when it was last given.
    pub code: Option<(u16, i64)>,
    /// The code is 1200 and young enough to leave the aircraft out of a pair of two such
    /// (OA-CA-078). A joined flight plan, which would keep it in, is not looked at here.
    pub untracked_code: bool,
}

/// The rows of the frame at `time_ns`, in address order; empty when it built none.
pub(crate) fn rate_rows(s: &Surveillance, time_ns: i64) -> Vec<RateRow> {
    let Some(scratch) = s.frame_scratch.as_ref() else {
        return Vec::new();
    };
    let std_of = |i: usize| {
        scratch
            .snapshot
            .vrate_var_fps2
            .get(i)
            .map_or(f64::NAN, |&v| f64::from(v).sqrt())
    };
    scratch
        .ca_rows
        .iter()
        .enumerate()
        .map(|(i, ca)| {
            let mut row = *ca;
            let radius = f64::from(row.r95_m);
            if !(0.0..=oa_ca::R95_CAP_M).contains(&radius) {
                row.r95_m = oa_ca::R95_CAP_M as f32;
            }
            let known = s.baro_seen.get(&row.addr);
            let outcome = row.vrate_fpm.is_nan().then(|| {
                if own_rate_bound_fpm(s, row.addr, time_ns) == 0 {
                    reported_rate_outcome(s, row.addr, time_ns).1
                } else {
                    5
                }
            });
            let code = oa_track_core::tracker_held_ident(s.trk(), row.addr)
                .filter(|&(code, _, at)| code != NO_IDENT && at != NO_IDENT_NS)
                .map(|(code, _, at)| (code, at));
            RateRow {
                row,
                tracker_rate_fpm: scratch
                    .snapshot
                    .vrate_fpm
                    .get(i)
                    .copied()
                    .unwrap_or(f32::NAN),
                tracker_std_fps: std_of(i),
                reported_fpm: known.and_then(|k| k.own.reported_fpm_within(time_ns, i64::MAX)),
                outcome,
                altitude_ns: known.map(super::BaroEvidence::source_ns),
                code,
                untracked_code: code.is_some_and(|(code, at)| {
                    code == UNTRACKED_CODE
                        && (0..=UNTRACKED_CODE_AGE_NS).contains(&time_ns.saturating_sub(at))
                }),
            }
        })
        .collect()
}
