//! The tracker's and the decoder's types as plain columns (**shell**, B1, D3): the one place where
//! `oa_track::TrackOutput` and `oa_adsb::Reports` meet the core. Every function here is shell:
//! each is a field-by-field view or a unit conversion (covariance to 95% radius, the tracker's
//! `O_*` bits to the core's `RF_*` bits), with no decision in it.

use crate::core::rows::{
    CallsignStats, Callsigns, RowColumns, RowsError, RF_COAST, RF_CODE_CONFLICT, RF_HAS_ALT,
    RF_IDENTITY_UNCONFIRMED, RF_LOW_QUALITY, RF_MOVE_UNCONFIRMED, RF_RADAR_DISAGREES,
    RF_REACQUIRED, RF_UNCERTAIN,
};
use crate::store::callsigns_build;
use oa_adsb::Reports;
use oa_display::core::traffic::NO_VRATE;
use oa_display::safety::{FeedState, FeedStatus};
use oa_feed::health::{FeedHealth, STATE_CONNECTED, STATE_DISCONNECTED, STATE_UNKNOWN};
use oa_track::fusion::FusionStats;
use oa_track::params::RATE_KNOWN_MAX_STD_FPS;
use oa_track::registration::RegState;
use oa_track::{
    r95_m_of, TrackOutput, O_COAST, O_CODE_CONFLICT, O_HAS_ALT, O_IDENTITY_UNCONFIRMED,
    O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_RADAR_DISAGREES, O_REACQUIRED,
    O_UNCERTAIN,
};

/// Caller-supplied feed freshness limits. The slow threshold is inclusive for `Slow`; the lost
/// threshold is inclusive for `Lost`. No facility-independent defaults are provided (IF-R4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedFreshnessLimits {
    slow_after_ns: i64,
    lost_after_ns: i64,
}

/// A freshness limit pair that cannot classify `Slow` before `Lost`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedFreshnessLimitError {
    SlowMustBePositive,
    LostMustExceedSlow,
}

impl FeedFreshnessLimits {
    /// Builds a validated limit pair in nanoseconds.
    pub fn new(slow_after_ns: i64, lost_after_ns: i64) -> Result<Self, FeedFreshnessLimitError> {
        if slow_after_ns <= 0 {
            return Err(FeedFreshnessLimitError::SlowMustBePositive);
        }
        if lost_after_ns <= slow_after_ns {
            return Err(FeedFreshnessLimitError::LostMustExceedSlow);
        }
        Ok(Self {
            slow_after_ns,
            lost_after_ns,
        })
    }
}

/// Converts one health snapshot to the display's plain feed status. `now_ns` must be in the same
/// clock domain as the receive timestamps supplied to `oa_feed::observe_frame`; a future frame or
/// message timestamp is surfaced as `ClockMismatch`, never treated as fresh. A MESSAGE means a framed
/// source message arrived, not that its payload decoded into an accepted track update.
pub fn feed_status_from_health(
    name: [u8; 8],
    health: &FeedHealth,
    now_ns: i64,
    limits: FeedFreshnessLimits,
) -> FeedStatus {
    let state = if !matches!(
        health.state,
        STATE_UNKNOWN | STATE_CONNECTED | STATE_DISCONNECTED
    ) || u128::from(health.messages) + u128::from(health.rejects)
        > u128::from(health.frames)
        || (health.state != STATE_UNKNOWN && health.frames == 0)
        || (health.messages == 0) != health.last_message_recv_ns.is_none()
    {
        FeedState::InvalidHealth
    } else if health.frames > 0 && health.last_recv_ns > now_ns {
        FeedState::ClockMismatch
    } else if let Some(last_message_ns) = health.last_message_recv_ns {
        if last_message_ns > now_ns {
            FeedState::ClockMismatch
        } else if health.state == STATE_DISCONNECTED {
            FeedState::Disconnected
        } else {
            let age_ns = i128::from(now_ns) - i128::from(last_message_ns);
            let age_ms = u32::try_from(age_ns / 1_000_000).ok();
            if age_ns >= i128::from(limits.lost_after_ns) {
                age_ms.map_or(FeedState::LostAgeOverflow, |age_ms| FeedState::Lost {
                    age_ms,
                })
            } else if age_ns >= i128::from(limits.slow_after_ns) {
                age_ms.map_or(FeedState::SlowAgeOverflow, |age_ms| FeedState::Slow {
                    age_ms,
                })
            } else {
                FeedState::Live
            }
        }
    } else if health.state == STATE_DISCONNECTED {
        FeedState::Disconnected
    } else if health.rejects > 0 {
        FeedState::RejectedInput {
            count: health.rejects,
        }
    } else {
        FeedState::NoMessageSeen
    };
    FeedStatus { name, state }
}

// The counters count different, sometimes overlapping work units. Comparing them separately
// preserves the indication without claiming a total number of affected aircraft.
fn radar_work_counters(stats: &FusionStats) -> [u64; 12] {
    [
        stats.bucket_plot_overflow,
        stats.bucket_work_capped,
        stats.assoc_refused,
        stats.prediction_refused,
        stats.cand_capacity,
        stats.track_refused,
        stats.scratch_full,
        stats.anon_plots_ungated,
        stats.init_capped,
        stats.init_plots_refused,
        stats.wide_full,
        stats.init_wide_full,
    ]
}

/// Supplies an extra scope banner when radar association or initiation loses work. Both
/// snapshots must refer to the same fusion instance and span the frame's reporting interval.
/// A decrease makes the work counters inconsistent. Use source freshness telemetry for arrival
/// and connectivity status. Each loss counter remains available in the fusion report.
pub fn radar_work_notice(previous: &FusionStats, current: &FusionStats) -> Option<FeedStatus> {
    let before = radar_work_counters(previous);
    let after = radar_work_counters(current);
    let state = if before.iter().zip(after).any(|(&old, new)| old > new) {
        FeedState::InvalidHealth
    } else if before != after {
        FeedState::CoverageLimited
    } else {
        return None;
    };
    Some(FeedStatus {
        name: *b"RADAR\0\0\0",
        state,
    })
}

/// The scope banner of radar number `radar` (its place in the fusion's site list) when its
/// registration is suspect: held on its last good estimate (OA-TRK-074), or not converging: no
/// reference taken though its prior has widened to the largest (OA-TRK-445), with the number of
/// times it has been raised; `None` when it is neither (suspect first when both). The feed name
/// is `R` and the number.
pub fn registration_notice(radar: usize, st: &RegState) -> Option<FeedStatus> {
    if !st.suspect && !st.not_converging {
        return None;
    }
    // The number in seven decimal digits, right aligned, then without its leading zeros.
    let mut digits = [b'0'; 7];
    let mut n = radar;
    for d in digits.iter_mut().rev() {
        *d = b'0' + (n % 10) as u8;
        n /= 10;
    }
    let zeros = digits.iter().take(6).take_while(|d| **d == b'0').count();
    let mut name = [0u8; 8];
    for (slot, c) in name
        .iter_mut()
        .zip(core::iter::once(&b'R').chain(digits.iter().skip(zeros)))
    {
        *slot = *c;
    }
    Some(FeedStatus {
        name,
        state: if st.suspect {
            FeedState::RegistrationSuspect {
                events: st.suspect_events,
            }
        } else {
            FeedState::RegistrationNotConverging {
                events: st.not_converging_events,
            }
        },
    })
}

/// The two columns that are computed, not viewed: reused from drain to drain. Plain data.
// A7.2: cold struct, size guard waived (one per run).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnBuf {
    r95_m: Vec<f64>,
    vrate_fpm: Vec<i16>,
    flags: Vec<u16>,
    meas_ns: Vec<i64>,
}

/// The time of every measurement given to the tracker, by address then time, so a tracker row can
/// be given the time of the newest measurement of its address at or before the row. Plain data.
// A7.2: cold struct, size guard waived (one per run).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MeasIndex {
    by_addr_time: Vec<(u32, i64)>,
}

/// The index of `meas`. Measurements the tracker later refuses are in it too: the newest
/// measurement heard, not the newest used, so a refused one can only make a track look younger
/// than the tracker's own view, never older.
pub fn meas_index(meas: &[oa_track::Measurement]) -> MeasIndex {
    let mut by_addr_time: Vec<(u32, i64)> = meas.iter().map(|m| (m.addr, m.toa_ns)).collect();
    by_addr_time.sort_unstable();
    MeasIndex { by_addr_time }
}

/// The time of the newest measurement of `addr` at or before `t_ns`; 0 (unknown, OA-DSP-099) when
/// there is none.
pub fn meas_time_of(index: &MeasIndex, addr: u32, t_ns: i64) -> i64 {
    let at = index
        .by_addr_time
        .partition_point(|&(a, t)| (a, t) <= (addr, t_ns));
    match at.checked_sub(1).and_then(|i| index.by_addr_time.get(i)) {
        Some(&(a, t)) if a == addr => t,
        _ => 0,
    }
}

/// The `RF_*` bits of the tracker's `O_*` bits.
pub fn row_flags(o: u16) -> u16 {
    let mut f = 0;
    for (from, to) in [
        (O_COAST, RF_COAST),
        (O_HAS_ALT, RF_HAS_ALT),
        (O_REACQUIRED, RF_REACQUIRED),
        (O_UNCERTAIN, RF_UNCERTAIN),
        (O_RADAR_DISAGREES, RF_RADAR_DISAGREES),
        (O_MOVE_UNCONFIRMED, RF_MOVE_UNCONFIRMED),
        (O_IDENTITY_UNCONFIRMED, RF_IDENTITY_UNCONFIRMED),
        (O_CODE_CONFLICT, RF_CODE_CONFLICT),
        (O_RADARS_SPLIT, RF_CODE_CONFLICT),
        (O_LOW_QUALITY, RF_LOW_QUALITY),
    ] {
        if o & from != 0 {
            f |= to;
        }
    }
    f
}

/// The vertical rate the display may show, feet per minute: the tracker's rate rounded to a whole
/// number and held to `-i16::MAX ..= i16::MAX`, or [`NO_VRATE`] when the row has no altitude, the
/// rate is not a number, or its standard deviation (from `var_fps2`, (ft/s)^2) is above
/// [`RATE_KNOWN_MAX_STD_FPS`]. An unknown rate is never read as level.
pub fn row_vrate_fpm(o: u16, vrate_fpm: f32, var_fps2: f32) -> i16 {
    let std_fps = f64::from(var_fps2).sqrt();
    // A NaN variance is unknown too.
    if o & O_HAS_ALT == 0
        || !vrate_fpm.is_finite()
        || std_fps.is_nan()
        || std_fps > RATE_KNOWN_MAX_STD_FPS
    {
        return NO_VRATE;
    }
    let r = oa_ieee::round(f64::from(vrate_fpm));
    r.clamp(-f64::from(i16::MAX), f64::from(i16::MAX)) as i16
}

/// The columns of a tracker output the display needs, as slices; the radius and flag columns are
/// filled into `buf`. A table made with `output_new_with_meas` gives each row the time of the
/// newest measurement the tracker applied to its track (OA-TRK-430); any other gives none.
pub fn row_columns<'a>(out: &'a TrackOutput, buf: &'a mut ColumnBuf) -> RowColumns<'a> {
    row_columns_inner(out, buf, None)
}

/// As [`row_columns`], with each row's measurement time taken from the tracker's own column when
/// the table has one, and otherwise from `index` (the newest measurement heard, refused ones
/// included, so never older than the tracker's view), so a row shows `OLD nn` only when its
/// newest measurement really is that old.
pub fn row_columns_with_meas<'a>(
    out: &'a TrackOutput,
    buf: &'a mut ColumnBuf,
    index: &MeasIndex,
) -> RowColumns<'a> {
    row_columns_inner(out, buf, Some(index))
}

fn row_columns_inner<'a>(
    out: &'a TrackOutput,
    buf: &'a mut ColumnBuf,
    index: Option<&MeasIndex>,
) -> RowColumns<'a> {
    buf.meas_ns.clear();
    let own = out.record_meas && out.meas_ns.len() == out.t_ns.len();
    // The caller's index is read only when the table has no column of its own.
    if let (false, Some(index)) = (own, index) {
        buf.meas_ns.extend(
            out.addr
                .iter()
                .zip(&out.t_ns)
                .map(|(&a, &t)| meas_time_of(index, a, t)),
        );
    }
    buf.r95_m.clear();
    buf.r95_m.extend(out.pos_cov_m2.iter().map(r95_m_of));
    buf.vrate_fpm.clear();
    buf.vrate_fpm.extend(
        out.flags
            .iter()
            .zip(&out.vrate_fpm)
            .zip(&out.vrate_var_fps2)
            .map(|((&o, &rate), &var)| row_vrate_fpm(o, rate, var)),
    );
    buf.flags.clear();
    buf.flags.extend(out.flags.iter().map(|&o| row_flags(o)));
    RowColumns {
        t_ns: &out.t_ns,
        addr: &out.addr,
        ident: &out.ident,
        ident_ns: &out.ident_ns,
        ident_conflict: &out.ident_conflict,
        lat_e7: &out.lat_e7,
        lon_e7: &out.lon_e7,
        vel_east_mps: &out.vel_east_mps,
        vel_north_mps: &out.vel_north_mps,
        r95_m: &buf.r95_m,
        alt_ft: &out.alt_ft,
        vrate_fpm: &buf.vrate_fpm,
        flags: &buf.flags,
        // The tracker's own column when it recorded one (OA-TRK-430); else the caller's index;
        // else none, which the display shows as `OLD?`.
        meas_ns: if own {
            Some(out.meas_ns.as_slice())
        } else {
            index.map(|_| buf.meas_ns.as_slice())
        },
    }
}

/// The callsigns heard in `reports` (see [`callsigns_build`]).
pub fn callsigns_from_reports(r: &Reports) -> Result<(Callsigns, CallsignStats), RowsError> {
    callsigns_build(&r.time_ns, &r.icao, &r.callsign)
}
