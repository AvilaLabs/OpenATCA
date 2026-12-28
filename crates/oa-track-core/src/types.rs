//! Plain data of the tracker interface: the measurement, the configuration, the output tables
//! and the counters. Core (pure). Hot structs carry exact size guards (A7).

use alloc::vec::Vec;
use core::fmt;

use crate::params::{
    CLOCK_STEP_LIMIT_NS, COAST_AFTER_INTERVALS, DROP_AFTER_NS, EXPECTED_INTERVAL_NS, INIT_M,
    INIT_N, LOG_CAPACITY, MAX_TRACKS, OOO_WINDOW_NS, OUT_CAPACITY, RING_DEPTH, TICK_NS,
};

/// Absent value of an altitude or rate column.
pub const NONE_I32: i32 = i32::MIN;
/// Absent address: a measurement without an address cannot be keyed to an ADS-B track.
pub const NO_ADDR: u32 = u32::MAX;
/// Largest aircraft address, including the non-ICAO bit 24.
pub const MAX_AIRCRAFT_ADDRESS: u32 = 0x01ff_ffff;
/// Local radar tracking handles start here and do not prove aircraft identity.
pub const RADAR_KEY_BASE: u32 = 0x4000_0000;
const _: () = assert!(RADAR_KEY_BASE > MAX_AIRCRAFT_ADDRESS);
/// Absent identity (Mode A) code.
pub const NO_IDENT: u16 = u16::MAX;
/// No source time for an observed Mode 3/A code.
pub const NO_IDENT_NS: i64 = i64::MIN;
/// The largest value of `ident_conflict`: 0 is no conflict, 1 a same-time conflict of ordinary
/// codes, and 2 to 5 a conflict in which an emergency code is among the codes (7600, 7700, 7500
/// and 7400). The numbers 2 to 4 were fixed first and are recorded in output rows, so the 7400 of
/// a UAS that has lost its link (JO 7110.65BB 5-2-6) takes the next number, 5, and the order of
/// precedence is [`ident_conflict_rank`], not the number. A conflict never hides an emergency.
pub const IDENT_CONFLICT_MAX: u8 = 5;

/// The `ident_conflict` level a code contributes to a same-time conflict: 1 for an ordinary code,
/// 2 for 7600 (radio failure), 3 for 7700 (emergency), 4 for 7500 (hijack), 5 for 7400 (UAS lost
/// link). A conflict keeps the level of highest [`ident_conflict_rank`] of the codes it has seen.
pub fn ident_conflict_level(code: u16) -> u8 {
    match code {
        0o7600 => 2,
        0o7700 => 3,
        0o7500 => 4,
        0o7400 => 5,
        _ => 1,
    }
}

/// The precedence of a conflict level, higher first: 0 for no conflict, 1 ordinary codes, then
/// 7400 (2), 7600 (3), 7700 (4) and 7500 (5). A level above [`IDENT_CONFLICT_MAX`] ranks as 0.
pub const fn ident_conflict_rank(level: u8) -> u8 {
    match level {
        1 => 1,
        5 => 2,
        2 => 3,
        3 => 4,
        4 => 5,
        _ => 0,
    }
}

/// The level of the two that has the higher [`ident_conflict_rank`] (the first on a tie).
pub const fn ident_conflict_higher(a: u8, b: u8) -> u8 {
    if ident_conflict_rank(b) > ident_conflict_rank(a) {
        b
    } else {
        a
    }
}

/// The emergency code a conflict level stands for, or [`NO_IDENT`] for no conflict or one of
/// ordinary codes.
pub fn ident_conflict_emergency(level: u8) -> u16 {
    match level {
        2 => 0o7600,
        3 => 0o7700,
        4 => 0o7500,
        5 => 0o7400,
        _ => NO_IDENT,
    }
}

/// [`Measurement::flags`]: the velocity fields are present.
pub const M_HAS_VEL: u8 = 1;
/// [`Measurement::flags`]: the altitude is geometric (height above the ellipsoid), not
/// barometric. The vertical filter follows barometric altitude, so a geometric altitude is
/// counted and not applied.
pub const M_ALT_GEOMETRIC: u8 = 2;
/// [`Measurement::flags`]: the report fails the 14 CFR 91.227 bar (NACp under 8, NIC under 7, SIL
/// under 3, version under 2, any of them unknown, or a source that is not ADS-B). The report is
/// tracked all the same; the track's rows carry [`O_LOW_QUALITY`] and [`O_UNCERTAIN`] until a
/// report that passes the bar is applied.
pub const M_LOW_QUALITY: u8 = 4;
/// [`Measurement::flags`]: the measurement is a radar plot converted by the fusion (an anonymous
/// or addressed plot of a radar), not an ADS-B report. The filter never re-anchors a track on a
/// radar plot it has refused as a jump (OA-TRK-438).
pub const M_RADAR_PLOT: u8 = 8;
/// [`Measurement::flags`]: something other than the report itself backs the address: a flight
/// plan held for it (the session) or a radar plot of it within the gate (the fusion). A track
/// begun by such a report is in no source's pool and is confirmed without a token
/// (OA-TRK-450); the bit says nothing about the position and is not hashed into any row.
pub const M_CORROBORATED: u8 = 16;
/// [`Measurement::flags`]: the measurement is a radar plot of a primary return only (I048/020 TYP
/// PSR: the radar saw an echo and no beacon reply), so it names no aircraft and carries no code.
/// Anonymous and keyed as any radar plot is; the bit says only how the plot was detected and is
/// not hashed into any row (OA-TRK-469).
pub const M_PRIMARY_ONLY: u8 = 32;
/// Set by the tracker on a report it keeps whose velocity its filter did not use.
pub const M_VEL_UNUSED: u8 = 64;

/// One sensor measurement: the interface radar plugs into later. `toa_ns` is the time of
/// applicability (Unix ns), never the arrival time.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Measurement {
    /// Time of applicability, Unix ns.
    pub toa_ns: i64,
    /// Position covariance in the local east-north plane, `[ee, en, nn]`, m^2.
    pub pos_cov_m2: [f32; 3],
    /// Velocity covariance, `[ee, en, nn]`, (m/s)^2; zero unless [`M_HAS_VEL`].
    pub vel_cov_m2s2: [f32; 3],
    /// True east and north velocity, m/s; meaningful only with [`M_HAS_VEL`].
    pub vel_east_mps: f32,
    pub vel_north_mps: f32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Altitude, feet, or [`NONE_I32`].
    pub alt_ft: i32,
    /// Vertical rate, feet per minute, or [`NONE_I32`].
    pub vrate_fpm: i32,
    /// Aircraft address (bit 24 set for non-ICAO), or an internal local tracking handle.
    /// Fusion input accepts aircraft addresses only; anonymous radar handles start at
    /// [`RADAR_KEY_BASE`]. [`NO_ADDR`] means absent and cannot key a track.
    pub addr: u32,
    /// Altitude quantisation step, feet (25, 100); 0 if the altitude has none.
    pub alt_quant_ft: u16,
    /// Sensor identifier.
    pub sensor: u16,
    /// Identity (Mode A) code, or [`NO_IDENT`].
    pub ident: u16,
    /// [`M_HAS_VEL`], [`M_ALT_GEOMETRIC`], [`M_LOW_QUALITY`], [`M_RADAR_PLOT`], [`M_CORROBORATED`]
    /// and [`M_PRIMARY_ONLY`].
    pub flags: u8,
    /// ADS-B emitter category byte (`"A3"` is 0xA3), 0 if not known or not ADS-B. The tracker
    /// trusts a cap-raising one only after it persists (`oa_adsb_model::category_observe`).
    pub category: u8,
    /// How far the reported velocity lags the aircraft's, seconds: the velocity is the aircraft's
    /// as of this long before the time of applicability. Zero (the velocity is current) unless the
    /// source says otherwise; ADS-B sets [`crate::params::VEL_LAG_S`]. Meaningful only with
    /// [`M_HAS_VEL`].
    pub vel_lag_s: f32,
}

// Budget: 8 (time) + 12 + 12 (covariances) + 8 (velocity) + 5 x 4 (position, altitude, rate,
// address) + 3 x 2 (quantisation, sensor, identity) + 1 (flags) + 1 (category) + 4 (velocity lag)
// = 72 packed; 72 with alignment.
// A7.1: three more bytes were cheaper than reordering around the 8-byte time.
const _: () = assert!(core::mem::size_of::<Measurement>() == 72);

/// Why a measurement was refused (E5). Indexes [`TrackerStats::refused`].
pub const REFUSE_NAMES: [&str; REFUSE_KINDS] = [
    "position_out_of_range",
    "bad_position_covariance",
    "bad_velocity",
    "bad_altitude",
    "no_address",
    "time_out_of_range",
    "mode_a_out_of_range",
];
/// Number of refusal reasons.
pub const REFUSE_KINDS: usize = 7;
pub const REF_POSITION: usize = 0;
pub const REF_POS_COV: usize = 1;
pub const REF_VELOCITY: usize = 2;
pub const REF_ALTITUDE: usize = 3;
pub const REF_NO_ADDRESS: usize = 4;
pub const REF_TIME: usize = 5;
pub const REF_IDENTITY: usize = 6;
/// A time of applicability, or a time the caller advances to, must be within this of the Unix
/// epoch, ns (a little over 146 years either side): further out is refused, so rounding to a tick
/// and stepping from tick to tick cannot overflow.
pub const TIME_LIMIT_NS: i64 = i64::MAX / 2;
/// Shortest and longest tick, ns (100 ms and a quarter of the range): a tick of 1 ns would make
/// every second of catching up a billion rows of work.
/// The shortest is 100 ms because display and output updates are at least that coarse.
pub const MIN_TICK_NS: i64 = 100_000_000;
pub const MAX_TICK_NS: i64 = i64::MAX / 4;

/// Why a track ended. Indexes [`TrackerStats::ended`] and [`TrackLog::reason`].
pub const END_NAMES: [&str; END_KINDS] =
    ["dropped_no_update", "tentative_expired", "flushed_at_end"];
pub const END_KINDS: usize = 3;
pub const END_DROPPED: u8 = 0;
pub const END_TENTATIVE: u8 = 1;
pub const END_FLUSHED: u8 = 2;

/// Settings of a tracker. Plain record (A1); A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackerConfig {
    /// Simultaneous tracks (the capacity of every per-track table).
    pub max_tracks: usize,
    /// Output table capacity between drains.
    pub out_capacity: usize,
    /// Track log capacity.
    pub log_capacity: usize,
    /// Fixed output rate, ns.
    pub tick_ns: i64,
    /// Expected interval between reports of one aircraft, ns.
    pub expected_interval_ns: i64,
    /// The interval the initiation window is `init_n` times, ns. Equal to the expected interval
    /// for a regular feed; for a thinned feed with a long tail of slow aircraft, a high
    /// percentile of the measured intervals, so slow aircraft can still be confirmed.
    pub init_interval_ns: i64,
    /// Coast after this many expected intervals without an update.
    pub coast_after_intervals: i64,
    /// Drop after this long without an update, ns.
    pub drop_after_ns: i64,
    /// A row whose 95% horizontal uncertainty radius is over this, metres
    /// ([`crate::params::COAST_MAX_R95_M`]; infinity turns the flag off), carries
    /// [`O_UNCERTAIN`]; the row is still published. Positive and not a number is refused.
    pub coast_max_r95_m: f64,
    /// An update after more than this many ns since the track's previous applied update carries
    /// [`O_REACQUIRED`] ([`crate::params::REACQUIRE_GAP_NS`]; `i64::MAX` turns the gap rule off).
    /// Positive.
    pub reacquire_gap_ns: i64,
    /// A velocity whose normalised squared innovation (2 degrees of freedom, the better of the
    /// two models) exceeds this is dropped and the position alone is applied, counted in
    /// `velocity_gated` ([`crate::params::VEL_GATE_CHI2`]; infinity turns the gate off).
    /// Positive and not a number is refused.
    pub vel_gate_chi2: f64,
    /// Manoeuvre allowance of the position gate, m/s^2: the gate (not the update) adds an
    /// isotropic variance `(0.5 a dt^2)^2` to the innovation covariance, `dt` the time since the
    /// track's last applied update. 0 is no allowance ([`crate::params::GATE_MANOEUVRE_MPS2`] by default). Finite and not negative.
    pub gate_manoeuvre_mps2: f64,
    /// Re-anchor after this many consecutive rejected reports that are each plausible after the
    /// previous rejected one (and the last also plausible after the track's last applied
    /// position), besides the `RESYNC_AFTER` rule. 0 is off; otherwise 2 to `RESYNC_AFTER`.
    /// The default is 2 (OA-TRK-414).
    pub resync_consistent_k: u8,
    /// Large-move rule (RT-239): a report that passes the position gate but lies farther than
    /// this, metres, from the track's predicted position is applied but marked unconfirmed until
    /// the next report decides ([`crate::params::CONFIRM_MOVE_M`]). Positive and finite; a value of 0 is
    /// refused, never read as "off" (`confirm_moves` turns the rule off).
    pub confirm_move_m: f64,
    /// A deciding report agrees with a path if within this, metres, of its prediction ([`crate::params::CONFIRM_AGREE_M`]). Positive and below `confirm_move_m`.
    pub confirm_agree_m: f64,
    /// The floor of the time within which the next report decides a move, ns
    /// ([`crate::params::CONFIRM_WINDOW_NS`]); the window is four expected report intervals, not
    /// under this and not over `drop_after_ns`.
    /// Over 0.5 s (the least separation of the confirming report).
    pub confirm_window_ns: i64,
    /// The large-move rule is on. True by default; false only by an explicit choice.
    pub confirm_moves: bool,
    /// How many unconfirmed moves can keep a rollback snapshot at once ([`crate::params::CONFIRM_POOL`],
    /// with the analysis of its size). The pool is allocated once, at most `max_tracks` entries
    /// of about 2.2 kB. A move that finds it full is applied and marked all the same, without a
    /// snapshot: it can be confirmed or left standing but not rolled back (`move_no_snapshot`).
    pub confirm_pool: usize,
    /// Out-of-order window, ns.
    pub ooo_window_ns: i64,
    /// Farthest a measurement may be ahead of the clock without a confirmed step, ns: at least
    /// the out-of-order window and below the drop age.
    pub clock_step_limit_ns: i64,
    /// The time a tentative track has to collect its `init_m` reports, ns. The confirmation window
    /// is its own setting, apart from `init_interval_ns`: an aircraft that reports less often than
    /// the expected interval can still be confirmed. [`crate::params::ADSB_CONFIRM_WINDOW_NS`]
    /// for the live ADS-B profile; `init_n * init_interval_ns` for every other profile.
    pub init_confirm_window_ns: i64,
    /// The window for an ICAO address, ns: the reports of a tentative track with a 24-bit ICAO
    /// address may be this far apart, as long as the pair passes the plausibility rule
    /// ([`crate::params::DROP_AFTER_NS`], the age at which a silent track is dropped). A
    /// non-ICAO address (the non-ICAO bit set: anonymous and TIS-B-style addresses, which
    /// distinct aircraft can share) keeps `init_confirm_window_ns`. The
    /// window of such an address is the longer of this and `init_confirm_window_ns`, and never over
    /// `drop_after_ns` (unless the plain window is); at or under the plain window the extension
    /// is off. Positive.
    pub init_confirm_window_icao_ns: i64,
    /// The fastest speed a posterior velocity is believed at, m/s ([`crate::params::MAX_TRACK_SPEED_MPS`];
    /// infinity turns the rule off). After an update, a velocity above it is replaced by the
    /// displacement over the time since the track's last applied report, with the covariance that
    /// displacement has, and counted in `speed_implausible`. Positive; not a number is refused.
    pub max_speed_mps: f64,
    /// Reports to confirm (M).
    pub init_m: u8,
    /// Window of the M, in reports (N).
    pub init_n: u8,
    /// Horizontal filter: 0 the interacting pair, 1 to 3 a single straight-model baseline
    /// ([`crate::params::CV_ONLY_Q`]).
    pub h_mode: u8,
}

/// The values of the design.
pub const DEFAULT_CONFIG: TrackerConfig = TrackerConfig {
    max_tracks: MAX_TRACKS,
    out_capacity: OUT_CAPACITY,
    log_capacity: LOG_CAPACITY,
    tick_ns: TICK_NS,
    expected_interval_ns: EXPECTED_INTERVAL_NS,
    init_interval_ns: EXPECTED_INTERVAL_NS,
    coast_after_intervals: COAST_AFTER_INTERVALS,
    drop_after_ns: DROP_AFTER_NS,
    coast_max_r95_m: crate::params::COAST_MAX_R95_M,
    reacquire_gap_ns: crate::params::REACQUIRE_GAP_NS,
    vel_gate_chi2: crate::params::VEL_GATE_CHI2,
    gate_manoeuvre_mps2: crate::params::GATE_MANOEUVRE_MPS2,
    resync_consistent_k: 2,
    confirm_move_m: crate::params::CONFIRM_MOVE_M,
    confirm_agree_m: crate::params::CONFIRM_AGREE_M,
    confirm_window_ns: crate::params::CONFIRM_WINDOW_NS,
    confirm_moves: true,
    confirm_pool: crate::params::CONFIRM_POOL,
    ooo_window_ns: OOO_WINDOW_NS,
    clock_step_limit_ns: CLOCK_STEP_LIMIT_NS,
    init_confirm_window_ns: INIT_N as i64 * EXPECTED_INTERVAL_NS,
    init_confirm_window_icao_ns: DROP_AFTER_NS,
    max_speed_mps: crate::params::MAX_TRACK_SPEED_MPS,
    init_m: INIT_M,
    init_n: INIT_N,
    h_mode: 0,
};

impl Default for TrackerConfig {
    fn default() -> Self {
        DEFAULT_CONFIG
    }
}

/// Why a configuration or a call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackError {
    /// A configuration value is out of range; the name says which.
    BadConfig(&'static str),
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackError::BadConfig(w) => write!(f, "bad configuration: {w}"),
        }
    }
}

impl core::error::Error for TrackError {}

/// Largest output or log table a configuration may ask for, rows.
pub const MAX_TABLE_ROWS: usize = 1 << 24;

/// Checks a configuration; the error names the first bad value.
pub fn check_config(c: &TrackerConfig) -> Result<(), TrackError> {
    let bad = |w: &'static str| Err(TrackError::BadConfig(w));
    if c.max_tracks == 0 || c.max_tracks > (1 << 24) {
        return bad("max_tracks");
    }
    if c.out_capacity == 0
        || c.log_capacity == 0
        || c.out_capacity > MAX_TABLE_ROWS
        || c.log_capacity > MAX_TABLE_ROWS
    {
        return bad("out_capacity or log_capacity");
    }
    if c.tick_ns <= 0 || c.expected_interval_ns <= 0 || c.init_interval_ns <= 0 {
        return bad("tick_ns, expected_interval_ns or init_interval_ns");
    }
    if !(MIN_TICK_NS..=MAX_TICK_NS).contains(&c.tick_ns) {
        return bad("tick_ns outside 100 ms to a quarter of the range");
    }
    if c.coast_max_r95_m.is_nan() || c.coast_max_r95_m <= 0.0 {
        return bad("coast_max_r95_m");
    }
    if c.reacquire_gap_ns <= 0 {
        return bad("reacquire_gap_ns");
    }
    if c.vel_gate_chi2.is_nan() || c.vel_gate_chi2 <= 0.0 {
        return bad("vel_gate_chi2");
    }
    if !c.gate_manoeuvre_mps2.is_finite() || c.gate_manoeuvre_mps2 < 0.0 {
        return bad("gate_manoeuvre_mps2");
    }
    if c.resync_consistent_k != 0
        && !(2..=crate::params::RESYNC_AFTER).contains(&c.resync_consistent_k)
    {
        return bad("resync_consistent_k");
    }
    if !c.confirm_move_m.is_finite() || c.confirm_move_m <= 0.0 {
        return bad("confirm_move_m");
    }
    if !c.confirm_agree_m.is_finite()
        || c.confirm_agree_m <= 0.0
        || c.confirm_agree_m >= c.confirm_move_m
    {
        return bad("confirm_agree_m");
    }
    if c.confirm_window_ns <= crate::params::CONFIRM_MIN_SEP_NS
        || c.confirm_window_ns > 86_400 * 1_000_000_000
    {
        return bad("confirm_window_ns");
    }
    if c.drop_after_ns < c.confirm_window_ns {
        return bad("drop_after_ns below confirm_window_ns");
    }
    if c.confirm_pool > (1 << 20) {
        return bad("confirm_pool");
    }
    if c.coast_after_intervals <= 0 || c.drop_after_ns <= 0 || c.ooo_window_ns < 0 {
        return bad("coast_after_intervals, drop_after_ns or ooo_window_ns");
    }
    if c.init_m == 0 || c.init_n < c.init_m || c.init_n > 16 {
        return bad("init_m or init_n");
    }
    if c.init_confirm_window_ns <= 0 || c.init_confirm_window_ns > 86_400 * 1_000_000_000 {
        return bad("init_confirm_window_ns");
    }
    if c.init_confirm_window_icao_ns <= 0 || c.init_confirm_window_icao_ns > 86_400 * 1_000_000_000
    {
        return bad("init_confirm_window_icao_ns");
    }
    if c.max_speed_mps.is_nan() || c.max_speed_mps <= 0.0 {
        return bad("max_speed_mps");
    }
    if c.clock_step_limit_ns < c.ooo_window_ns || c.clock_step_limit_ns >= c.drop_after_ns {
        return bad("clock_step_limit_ns below ooo_window_ns or not below drop_after_ns");
    }
    // Times are compared in ns; keep the products far from overflow.
    let max_interval = i64::max(
        i64::max(
            i64::max(c.drop_after_ns, c.ooo_window_ns),
            c.expected_interval_ns,
        ),
        c.init_interval_ns,
    );
    if max_interval > 86_400 * 1_000_000_000 {
        return bad("a time over one day");
    }
    if c.h_mode > 3 {
        return bad("h_mode");
    }
    if RING_DEPTH < 2 {
        return bad("ring depth");
    }
    Ok(())
}

/// Convert degrees to 1e-7-degree units, returning `None` for non-finite values or values outside
/// the `i32` range. Callers must refuse an unusable coordinate rather than saturating it to zero.
pub fn to_e7(d: f64) -> Option<i32> {
    let v = oa_ieee::round(d * 1.0e7);
    // Both bounds are exactly representable; the range test also fails for NaN.
    (v >= f64::from(i32::MIN) && v <= f64::from(i32::MAX)).then_some(v as i32)
}

/// [`TrackOutput::flags`]: the track is coasting.
pub const O_COAST: u16 = 1;
/// The altitude columns are meaningful. Without it `alt_ft`, `alt_var_ft2` and `vrate_fpm` are
/// NaN (absent, not 0 ft).
pub const O_HAS_ALT: u16 = 2;
/// The row is a fixed-rate tick, not an update.
pub const O_TICK: u16 = 4;
/// A radar disagrees with this address's track: a Mode S plot with the address fell outside the
/// wide gate of the track within the last few scans of a radar. The track's position is not
/// changed by it; a consumer reads it as "this track's position is contradicted by radar" (a
/// spoofed or faulty ADS-B position, or another aircraft on the address).
pub const O_RADAR_DISAGREES: u16 = 8;
/// The key is a local radar tracking handle, without a confirmed aircraft address. It may
/// describe the same aircraft as another hypothesis; proximity and Mode A do not settle this.
pub const O_IDENTITY_UNCONFIRMED: u16 = 16;
/// The row's 95% horizontal uncertainty radius (see [`crate::r95_m_of`]) exceeds
/// [`crate::params::COAST_MAX_R95_M`], coasting or not: the position is shown, not known well.
pub const O_UNCERTAIN: u16 = 32;
/// The first update row after the track was uncertain, or after a gap of more than
/// [`crate::params::REACQUIRE_GAP_NS`] since its previous applied update, or after a re-anchor on
/// a report: the position may have jumped.
pub const O_REACQUIRED: u16 = 64;
/// The track's last position was a move of more than [`crate::params::CONFIRM_MOVE_M`] from its
/// predicted position that no second report has confirmed yet (RT-239): the position is applied
/// but may be a forged or faulty report, and `pos_cov_m2` is widened to cover the old path. The
/// flag is on every row of the track, update or tick, until its next report decides. A display
/// must show it.
pub const O_MOVE_UNCONFIRMED: u16 = 128;
/// The latest report applied to the track fails the 14 CFR 91.227 bar ([`M_LOW_QUALITY`]): NACp
/// under 8, NIC under 7, SIL under 3, version under 2, any of them unknown, or a source that is
/// not ADS-B. The track is real and shown; the row also carries [`O_UNCERTAIN`]. The flag clears
/// with the next applied report that passes the bar.
pub const O_LOW_QUALITY: u16 = 256;
/// Two radars each report a stable, different discrete Mode 3/A code on plots applied to this
/// radar-only track (see `oa_track::code_conflict`): the track may be two aircraft joined into
/// one. Nothing about the track's position or state changes; a display must show it. Like
/// [`O_LOW_QUALITY`] it lies above the low byte that the canonical row and the output digest hold.
pub const O_CODE_CONFLICT: u16 = 512;
/// Two radars' plots applied to this radar-only track lie persistently apart from where the track
/// is expected, in different directions (see `oa_track::radar_split`): the track may be two
/// aircraft joined into one, whatever their codes. Nothing about the track's position or state
/// changes; a display must show it. Above the low byte like [`O_CODE_CONFLICT`].
pub const O_RADARS_SPLIT: u16 = 1024;

/// The track's speed and heading are not published as known: it has had no report with a velocity
/// and fewer than [`crate::params::VELOCITY_KNOWN_REPORTS`] reports spanning
/// [`crate::params::VELOCITY_KNOWN_SPAN_NS`] (a first report, or a track just started again). The
/// filter's own velocity and its covariance are in the row as ever; a consumer that shows or
/// records a speed shows it as not provided. Above the low byte like [`O_LOW_QUALITY`], so the
/// output digest does not hold it.
pub const O_VELOCITY_UNKNOWN: u16 = 2048;

/// The east and north velocity a consumer publishes for a track row with these `flags`: the
/// row's own, or `i32::MIN` for both (the interface's not-provided value) when the row says its
/// speed is not known ([`O_VELOCITY_UNKNOWN`]).
pub const fn published_velocity_mmps(flags: u16, east: i32, north: i32) -> (i32, i32) {
    if flags & O_VELOCITY_UNKNOWN != 0 {
        (i32::MIN, i32::MIN)
    } else {
        (east, north)
    }
}

/// Output rows, struct-of-arrays (A3), bounded: a push past the capacity is counted in
/// `overflow` and the row is lost (C2). The consumer calls [`crate::output_clear`] after reading.
///
/// Time in the table is not monotonic across a step back of the tracker clock
/// ([`TrackerStats::time_steps_back`]): rows after it carry earlier times than rows before it, by
/// as much as the clock had been moved ahead. A consumer that orders or deduplicates by time
/// must expect that once per step back.
// A7.2: cold struct (a collection of columns), size guard waived
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackOutput {
    pub capacity: usize,
    /// Rows lost because the table was full.
    pub overflow: u64,
    /// When set, a row stamped before this time (Unix ns) is not stored: the consumer reads no
    /// older row, so it takes no room and is not an overflow. It is counted in `skipped`.
    pub keep_from_ns: Option<i64>,
    /// Rows not stored because they were older than `keep_from_ns`.
    pub skipped: u64,
    /// Time of the state, Unix ns.
    pub t_ns: Vec<i64>,
    pub addr: Vec<u32>,
    /// Last observed Mode 3/A code; `NO_IDENT` means no code has been observed.
    pub ident: Vec<u16>,
    /// Applicability time of `ident`; `NO_IDENT_NS` when `ident` is absent.
    pub ident_ns: Vec<i64>,
    /// Same-time source reports with different codes; one byte per row (0 none, 1 to
    /// [`IDENT_CONFLICT_MAX`] as [`ident_conflict_level`]).
    pub ident_conflict: Vec<u8>,
    pub lat_e7: Vec<i32>,
    pub lon_e7: Vec<i32>,
    /// True east and north velocity, m/s.
    pub vel_east_mps: Vec<f32>,
    pub vel_north_mps: Vec<f32>,
    /// Position covariance `[ee, en, nn]` in the east-north plane, m^2.
    pub pos_cov_m2: Vec<[f32; 3]>,
    /// Velocity covariance `[ee, en, nn]`, (m/s)^2.
    pub vel_cov_m2s2: Vec<[f32; 3]>,
    /// Turn rate (positive clockwise seen from above), rad/s.
    pub turn_rate_rps: Vec<f32>,
    /// Barometric altitude, feet, and its variance, ft^2; NaN when the row has no altitude
    /// ([`O_HAS_ALT`] clear).
    pub alt_ft: Vec<f32>,
    pub alt_var_ft2: Vec<f32>,
    /// Vertical rate, feet per minute; NaN when the row has no altitude.
    pub vrate_fpm: Vec<f32>,
    /// Variance of the vertical rate, (ft/s)^2, from the combined vertical models; NaN when the row
    /// has no altitude. The rate is known only when its standard deviation is at or below
    /// [`RATE_KNOWN_MAX_STD_FPS`].
    pub vrate_var_fps2: Vec<f32>,
    /// Horizontal model probabilities `[straight, turn]`.
    pub mu_h: Vec<[f32; 2]>,
    /// Vertical model probabilities `[level, climb or descent]`.
    pub mu_v: Vec<[f32; 2]>,
    /// The `O_*` flags ([`O_COAST`], [`O_HAS_ALT`], [`O_TICK`], [`O_RADAR_DISAGREES`], ...).
    pub flags: Vec<u16>,
    /// Whether `meas_ns` is filled; set only by [`output_new_with_meas`], so a table made by
    /// [`output_new`] reserves, fills and checkpoints nothing for it.
    pub record_meas: bool,
    /// Per row, the time (Unix ns) of the newest measurement the tracker APPLIED to the track at
    /// the moment the row was written (OA-TRK-430); 0 when none is known. A measurement the tracker refused is never in it. Empty unless
    /// `record_meas`; then one entry per row. It is not part of the output digest.
    pub meas_ns: Vec<i64>,
}

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn output_checkpoint(source: &TrackOutput) -> Option<TrackOutput> {
    Some(TrackOutput {
        capacity: source.capacity,
        overflow: source.overflow,
        keep_from_ns: source.keep_from_ns,
        skipped: source.skipped,
        t_ns: crate::checkpoint_vec(&source.t_ns, source.capacity)?,
        addr: crate::checkpoint_vec(&source.addr, source.capacity)?,
        ident: crate::checkpoint_vec(&source.ident, source.capacity)?,
        ident_ns: crate::checkpoint_vec(&source.ident_ns, source.capacity)?,
        ident_conflict: crate::checkpoint_vec(&source.ident_conflict, source.capacity)?,
        lat_e7: crate::checkpoint_vec(&source.lat_e7, source.capacity)?,
        lon_e7: crate::checkpoint_vec(&source.lon_e7, source.capacity)?,
        vel_east_mps: crate::checkpoint_vec(&source.vel_east_mps, source.capacity)?,
        vel_north_mps: crate::checkpoint_vec(&source.vel_north_mps, source.capacity)?,
        pos_cov_m2: crate::checkpoint_vec(&source.pos_cov_m2, source.capacity)?,
        vel_cov_m2s2: crate::checkpoint_vec(&source.vel_cov_m2s2, source.capacity)?,
        turn_rate_rps: crate::checkpoint_vec(&source.turn_rate_rps, source.capacity)?,
        alt_ft: crate::checkpoint_vec(&source.alt_ft, source.capacity)?,
        alt_var_ft2: crate::checkpoint_vec(&source.alt_var_ft2, source.capacity)?,
        vrate_fpm: crate::checkpoint_vec(&source.vrate_fpm, source.capacity)?,
        vrate_var_fps2: crate::checkpoint_vec(&source.vrate_var_fps2, source.capacity)?,
        mu_h: crate::checkpoint_vec(&source.mu_h, source.capacity)?,
        mu_v: crate::checkpoint_vec(&source.mu_v, source.capacity)?,
        flags: crate::checkpoint_vec(&source.flags, source.capacity)?,
        record_meas: source.record_meas,
        meas_ns: if source.record_meas {
            crate::checkpoint_vec(&source.meas_ns, source.capacity)?
        } else {
            Vec::new()
        },
    })
}

/// One row of a [`TrackOutput`] to be pushed. Plain data (A1); A7.2: transient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutRow {
    pub t_ns: i64,
    pub addr: u32,
    /// Last observed Mode 3/A code, or `NO_IDENT`.
    pub ident: u16,
    /// Applicability time of `ident`, or `NO_IDENT_NS`.
    pub ident_ns: i64,
    /// Nonzero when same-time sources reported different codes for this track: 1, or 2 to
    /// [`IDENT_CONFLICT_MAX`] when an emergency code is among them ([`ident_conflict_level`]).
    pub ident_conflict: u8,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub vel_east_mps: f32,
    pub vel_north_mps: f32,
    pub pos_cov_m2: [f32; 3],
    pub vel_cov_m2s2: [f32; 3],
    pub turn_rate_rps: f32,
    pub alt_ft: f32,
    pub alt_var_ft2: f32,
    pub vrate_fpm: f32,
    pub vrate_var_fps2: f32,
    pub mu_h: [f32; 2],
    pub mu_v: [f32; 2],
    pub flags: u16,
}

/// An output table with every column allocated for `capacity` rows.
pub fn output_new(capacity: usize) -> TrackOutput {
    TrackOutput {
        capacity,
        overflow: 0,
        keep_from_ns: None,
        skipped: 0,
        t_ns: Vec::with_capacity(capacity),
        addr: Vec::with_capacity(capacity),
        ident: Vec::with_capacity(capacity),
        ident_ns: Vec::with_capacity(capacity),
        ident_conflict: Vec::with_capacity(capacity),
        lat_e7: Vec::with_capacity(capacity),
        lon_e7: Vec::with_capacity(capacity),
        vel_east_mps: Vec::with_capacity(capacity),
        vel_north_mps: Vec::with_capacity(capacity),
        pos_cov_m2: Vec::with_capacity(capacity),
        vel_cov_m2s2: Vec::with_capacity(capacity),
        turn_rate_rps: Vec::with_capacity(capacity),
        alt_ft: Vec::with_capacity(capacity),
        alt_var_ft2: Vec::with_capacity(capacity),
        vrate_fpm: Vec::with_capacity(capacity),
        vrate_var_fps2: Vec::with_capacity(capacity),
        mu_h: Vec::with_capacity(capacity),
        mu_v: Vec::with_capacity(capacity),
        flags: Vec::with_capacity(capacity),
        record_meas: false,
        meas_ns: Vec::new(),
    }
}

/// As [`output_new`], and every row also carries the time of the newest measurement applied to
/// its track (`meas_ns`, OA-TRK-430): one more column of `capacity` times, allocated here once.
pub fn output_new_with_meas(capacity: usize) -> TrackOutput {
    let mut o = output_new(capacity);
    o.record_meas = true;
    o.meas_ns = Vec::with_capacity(capacity);
    o
}

/// Rows in the table.
pub fn output_len(o: &TrackOutput) -> usize {
    o.t_ns.len()
}

/// Removes every row, keeping the allocation; the overflow count is kept.
pub fn output_clear(o: &mut TrackOutput) {
    o.t_ns.clear();
    o.addr.clear();
    o.ident.clear();
    o.ident_ns.clear();
    o.ident_conflict.clear();
    o.lat_e7.clear();
    o.lon_e7.clear();
    o.vel_east_mps.clear();
    o.vel_north_mps.clear();
    o.pos_cov_m2.clear();
    o.vel_cov_m2s2.clear();
    o.turn_rate_rps.clear();
    o.alt_ft.clear();
    o.alt_var_ft2.clear();
    o.vrate_fpm.clear();
    o.vrate_var_fps2.clear();
    o.mu_h.clear();
    o.mu_v.clear();
    o.flags.clear();
    o.meas_ns.clear();
}

/// Append one row to a [`TrackOutput`], or count one overflow when its row capacity is full.
///
/// The row count is `t_ns.len()`. On success, every output column receives exactly one value;
/// when full, no column changes and `overflow` is saturating-incremented. Callers that need the
/// table's columns allocated once should construct it with [`output_new`]; this function assumes
/// the column lengths have remained aligned through `output_new`, `output_push` and
/// [`output_clear`].
pub fn output_push(o: &mut TrackOutput, r: &OutRow) {
    output_push_meas(o, r, 0);
}

/// As [`output_push`], with the time of the newest measurement applied to the row's track, kept
/// when the table records it (`record_meas`); 0 is unknown.
pub fn output_push_meas(o: &mut TrackOutput, r: &OutRow, meas_ns: i64) {
    if o.keep_from_ns.is_some_and(|from| r.t_ns < from) {
        o.skipped = o.skipped.saturating_add(1);
        return;
    }
    if o.t_ns.len() >= o.capacity {
        o.overflow = o.overflow.saturating_add(1);
        return;
    }
    o.t_ns.push(r.t_ns);
    o.addr.push(r.addr);
    o.ident.push(r.ident);
    o.ident_ns.push(r.ident_ns);
    o.ident_conflict.push(r.ident_conflict);
    o.lat_e7.push(r.lat_e7);
    o.lon_e7.push(r.lon_e7);
    o.vel_east_mps.push(r.vel_east_mps);
    o.vel_north_mps.push(r.vel_north_mps);
    o.pos_cov_m2.push(r.pos_cov_m2);
    o.vel_cov_m2s2.push(r.vel_cov_m2s2);
    o.turn_rate_rps.push(r.turn_rate_rps);
    o.alt_ft.push(r.alt_ft);
    o.alt_var_ft2.push(r.alt_var_ft2);
    o.vrate_fpm.push(r.vrate_fpm);
    o.vrate_var_fps2.push(r.vrate_var_fps2);
    o.mu_h.push(r.mu_h);
    o.mu_v.push(r.mu_v);
    o.flags.push(r.flags);
    if o.record_meas {
        o.meas_ns.push(meas_ns);
    }
}

/// One finished track (or one flushed at the end of the input), struct-of-arrays, bounded like
/// the output: overflow is counted. Written when a track ends.
// A7.2: cold struct (a collection of columns), size guard waived
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackLog {
    pub capacity: usize,
    pub overflow: u64,
    pub addr: Vec<u32>,
    /// Time of the first report, Unix ns.
    pub first_ns: Vec<i64>,
    /// Time the track was confirmed, Unix ns; `i64::MIN` if it never was.
    pub confirmed_ns: Vec<i64>,
    /// Time of the last applied update, Unix ns.
    pub last_ns: Vec<i64>,
    /// Updates applied.
    pub updates: Vec<u32>,
    /// `END_*`.
    pub reason: Vec<u8>,
}

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn log_checkpoint(source: &TrackLog) -> Option<TrackLog> {
    Some(TrackLog {
        capacity: source.capacity,
        overflow: source.overflow,
        addr: crate::checkpoint_vec(&source.addr, source.capacity)?,
        first_ns: crate::checkpoint_vec(&source.first_ns, source.capacity)?,
        confirmed_ns: crate::checkpoint_vec(&source.confirmed_ns, source.capacity)?,
        last_ns: crate::checkpoint_vec(&source.last_ns, source.capacity)?,
        updates: crate::checkpoint_vec(&source.updates, source.capacity)?,
        reason: crate::checkpoint_vec(&source.reason, source.capacity)?,
    })
}

/// Removes every entry, keeping the allocation; the overflow count is kept (as [`output_clear`]).
pub fn log_clear(l: &mut TrackLog) {
    l.addr.clear();
    l.first_ns.clear();
    l.confirmed_ns.clear();
    l.last_ns.clear();
    l.updates.clear();
    l.reason.clear();
}

/// A log with room for `capacity` entries.
pub fn log_new(capacity: usize) -> TrackLog {
    TrackLog {
        capacity,
        overflow: 0,
        addr: Vec::with_capacity(capacity),
        first_ns: Vec::with_capacity(capacity),
        confirmed_ns: Vec::with_capacity(capacity),
        last_ns: Vec::with_capacity(capacity),
        updates: Vec::with_capacity(capacity),
        reason: Vec::with_capacity(capacity),
    }
}

/// Why a read-only track forecast is unavailable. No track is distinct from a failed forecast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictError {
    /// No live track has the requested key.
    NoTrack,
    /// Horizontal prediction could not produce valid numerical moments.
    Numerical,
    /// The requested time or projected output cannot be represented.
    Unrepresentable,
}

/// The counters of a tracker. Plain record (A1); A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackerStats {
    /// Measurements offered.
    pub offered: u64,
    /// Same-time source Mode 3/A reports that disagreed for a track; neither code was chosen.
    pub ident_conflicts: u64,
    /// Measurements applied to a filter (including those by re-filtering), not those that
    /// restarted it (`resyncs`).
    pub applied: u64,
    /// Refused by validation, by reason ([`REFUSE_NAMES`]).
    pub refused: [u64; REFUSE_KINDS],
    /// Same time and sensor as the newest update: counted and dropped.
    pub duplicates: u64,
    /// Older than the out-of-order window: counted and dropped.
    pub late_window: u64,
    /// Inside the window but older than every stored state of the track: counted and dropped.
    pub late_ring: u64,
    /// Applied out of order by re-filtering.
    pub refiltered: u64,
    /// Stored updates re-applied during re-filtering.
    pub replayed: u64,
    /// Position innovation too large; not applied, and the filter not restarted (a restart is
    /// counted in `resyncs` only).
    pub jump_rejected: u64,
    /// Measurement or history reconstruction refused because horizontal numerical prediction
    /// failed. The prior per-track state is retained; this is counted loss.
    pub numerical_refused: u64,
    /// Filters restarted at the measurement, after repeated rejections or a consistent run of
    /// them or a failed update: that measurement's one outcome (not also applied or rejected).
    pub resyncs: u64,
    /// Altitude innovation too large; altitude not applied.
    pub alt_rejected: u64,
    /// Geometric altitudes not applied to the barometric filter.
    pub alt_geometric_skipped: u64,
    /// No free track slot: measurement refused.
    pub capacity_refused: u64,
    /// Tracks started.
    pub started: u64,
    /// Tracks confirmed.
    pub confirmed: u64,
    /// Tracks ended, by reason ([`END_NAMES`]).
    pub ended: [u64; END_KINDS],
    /// Tentative tracks restarted because the second report was not plausible.
    pub init_implausible: u64,
    /// Tentative tracks restarted because the window passed without confirmation.
    pub init_window_expired: u64,
    /// Second reports of an ICAO address that came after `init_confirm_window_ns` but within
    /// `init_confirm_window_icao_ns` and passed the plausibility rule: the pair was kept, not
    /// restarted.
    pub init_window_extended: u64,
    /// Updates whose posterior velocity was above `max_speed_mps`, so that the velocity was set from
    /// the displacement over the elapsed time (or, for a step under half a second, kept at its
    /// prediction). The first application's count, as `velocity_gated`.
    pub speed_implausible: u64,
    /// Large moves that came with a rejected altitude: the report is taken as another aircraft
    /// sharing the address, and the filter restarts at it instead of moving (also counted in
    /// `resyncs`).
    pub moves_alt_restarted: u64,
    /// Fixed-rate ticks emitted.
    pub ticks: u64,
    /// Ticks skipped, not emitted, because every track had already expired by then: the tick
    /// grid jumped over them (the gap after a confirmed time step, or a long `tracker_advance`).
    pub ticks_skipped: u64,
    /// Output rows computed (a row is computed before the table can refuse it): the work of the
    /// emitter, which a full table must not keep growing.
    pub rows_computed: u64,
    /// Output rows not emitted because the track's predicted position cannot be represented (it
    /// lies past the projection's domain, is not a number, or numerical prediction failed):
    /// refused and counted, never a coordinate of 0.
    pub rows_unrepresentable: u64,
    /// Rows emitted with [`O_UNCERTAIN`] (95% horizontal uncertainty over
    /// [`crate::params::COAST_MAX_R95_M`]), coasting or not: designed behaviour, not lost work.
    pub rows_uncertain: u64,
    /// Rows refused because the position covariance is not a number: counted as loss, never
    /// emitted.
    pub nan_covariance: u64,
    /// Velocities dropped by the velocity gate (the position of the same measurement was
    /// applied): designed behaviour, not lost work.
    pub velocity_gated: u64,
    /// Measurements more than the step limit ahead of the tracker clock and not yet confirmed:
    /// counted and not applied.
    pub time_held: u64,
    /// Forward steps of the tracker clock confirmed by consecutive far-ahead measurements.
    pub time_steps: u64,
    /// Held measurements applied after the step that confirmed them (confirmation delays data, it
    /// does not lose it). `time_held` minus this is what a refuted run or a full buffer discarded.
    pub time_held_applied: u64,
    /// Steps of the tracker clock back, confirmed by a run of late refusals (the clock had been
    /// moved ahead of the real time). Output rows after one carry earlier times than rows before.
    pub time_steps_back: u64,
    /// Tracks dropped by a step back because their last update was after the new clock.
    pub time_future_dropped: u64,
    /// Sensor table entries reused while the table was full.
    pub time_sensor_evicted: u64,
    /// Reports of a confirmed track that passed the position gate but moved it by more than
    /// `confirm_move_m` from its predicted position: applied, and the track marked
    /// [`O_MOVE_UNCONFIRMED`] until its next report decides.
    pub moves_unconfirmed: u64,
    /// Moves confirmed by the next report agreeing with the moved track.
    pub moves_confirmed: u64,
    /// Moves rolled back: the next report agreed with the old path and not with the moved track,
    /// so the track was restored to its state from before the move and the report applied to it.
    pub moves_rolled_back: u64,
    /// Moves the next report neither confirmed nor refuted (it agreed with neither path, or came
    /// after the window) and that report was applied: the move stands, the mark is cleared.
    pub moves_undecided: u64,
    /// Deciding reports that were not applied (the gate rejected them, or the update was
    /// refused): they decide nothing, the mark and the snapshot stay.
    pub moves_decision_rejected: u64,
    /// Late re-filters that moved a confirmed track's estimate by more than `confirm_move_m`:
    /// counted in `moves_unconfirmed` too, marked with the state from before the replay.
    pub moves_late: u64,
    /// Late re-filters while a move was unconfirmed that could not derive the rollback point again
    /// (the report that made the move is no longer in the ring, or nothing before it is held):
    /// the snapshot is dropped, the mark stays and a refuting report cannot roll back.
    pub moves_rollback_lost_late: u64,
    /// Moves that ended with the track: it ended (dropped, expired, flushed).
    pub moves_abandoned_ended: u64,
    /// Moves that ended with the track restarted (initiation window, implausible report).
    pub moves_abandoned_restarted: u64,
    /// Moves that ended with the filter re-synchronised.
    pub moves_abandoned_resync: u64,
    /// Moves that ended with the track demoted to tentative by a late re-filter.
    pub moves_abandoned_demoted: u64,
    /// Reports that agreed with the old path of an unconfirmed move for the first time: a vote,
    /// not a rollback (a rollback needs a second, RT-273).
    pub moves_old_path_votes: u64,
    /// Deciding reports of an unconfirmed move whose old path has a snapshot that cannot be
    /// predicted at the report's time: no agreement with anything, the move stands (RT-276).
    pub moves_old_path_unpredictable: u64,
    /// Moves ended by a filter resynchronisation (five refused reports in a row): the rows after
    /// it stay marked and uncertain until the move's window would have ended, the old path being
    /// gone with the resynchronised filter. Counted with `moves_abandoned_resync`.
    pub moves_resync_marked: u64,
    /// Moves applied and marked without a rollback snapshot: the pool was full.
    pub move_no_snapshot: u64,
    /// Rows of a marked track whose widened radius could not be computed: they carry a radius of
    /// [`crate::params::FAIL_CLOSED_R95_M`] (500 km) instead (fail closed).
    pub move_widen_failed: u64,
    /// A report the filter returned as a large move although the rule was off for it (cannot
    /// happen): refused and counted.
    pub moves_internal_refused: u64,
    /// The most tracks with an unconfirmed move at once.
    pub moves_peak_active: u64,
    /// Sum and count of the position normalised innovation squared (expected 2 per update).
    pub nis_sum: f64,
    pub nis_n: u64,
    /// New addresses nothing backs that were refused: the pool of their source was full (a quarter
    /// of the table), or the free places were down to the reserve kept for backed ones
    /// (OA-TRK-450). Not in
    /// `capacity_refused`, which counts a full table.
    pub pool_refused: u64,
    /// Uncorroborated tracks that had their reports and were held tentative for want of a token
    /// of their source's bucket, or because the free places were down to the reserve, once per
    /// track (OA-TRK-450).
    pub flood_held: u64,
    /// Confirmations of uncorroborated tracks made without a token because the tracker was in the
    /// first 120 s after its start (OA-TRK-450).
    pub flood_bypassed: u64,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod checkpoint_tests {
    use super::*;

    fn output_row(time: i64, address: u32) -> OutRow {
        OutRow {
            t_ns: time,
            addr: address,
            ident: NO_IDENT,
            ident_ns: NO_IDENT_NS,
            ident_conflict: 0,
            lat_e7: 41_000_000,
            lon_e7: -87_000_000,
            vel_east_mps: 12.0,
            vel_north_mps: 4.0,
            pos_cov_m2: [1.0, 0.0, 1.0],
            vel_cov_m2s2: [2.0, 0.0, 2.0],
            turn_rate_rps: 0.0,
            alt_ft: 10_000.0,
            alt_var_ft2: 25.0,
            vrate_fpm: 0.0,
            vrate_var_fps2: 0.0,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags: 0,
        }
    }

    fn append_log_row(log: &mut TrackLog, address: u32, time: i64) {
        log.addr.push(address);
        log.first_ns.push(time);
        log.confirmed_ns.push(time);
        log.last_ns.push(time);
        log.updates.push(1);
        log.reason.push(END_FLUSHED);
    }

    // REQ: OA-TRK-430
    #[test]
    fn the_measurement_time_column_is_filled_only_when_asked_and_stays_aligned() {
        // Off: nothing reserved, nothing pushed, nothing checkpointed.
        let mut off = output_new(2);
        output_push_meas(&mut off, &output_row(1_000, 1), 900);
        assert!(!off.record_meas && off.meas_ns.is_empty() && off.meas_ns.capacity() == 0);
        assert!(
            output_checkpoint(&off)
                .expect("checkpoint")
                .meas_ns
                .capacity()
                == 0
        );

        // On: one entry per row, 0 from a plain push, the given time from push_meas.
        let mut on = output_new_with_meas(2);
        assert!(on.record_meas && on.meas_ns.capacity() >= 2);
        output_push(&mut on, &output_row(1_000, 1));
        output_push_meas(&mut on, &output_row(2_000, 1), 1_500);
        assert_eq!(on.meas_ns, vec![0, 1_500]);
        // A full table counts the overflow and adds no time.
        output_push_meas(&mut on, &output_row(3_000, 1), 2_500);
        assert_eq!((on.overflow, on.meas_ns.len(), on.t_ns.len()), (1, 2, 2));
        let copy = output_checkpoint(&on).expect("checkpoint");
        assert_eq!(copy, on);
        output_clear(&mut on);
        assert!(on.meas_ns.is_empty() && on.record_meas);
        // A row older than the keep time is skipped with its time.
        on.keep_from_ns = Some(5_000);
        output_push_meas(&mut on, &output_row(4_000, 1), 3_000);
        assert_eq!((on.skipped, on.meas_ns.len(), on.t_ns.len()), (1, 0, 0));
    }

    // Mutation: return None/default from output_checkpoint.
    #[test]
    fn output_checkpoint_preserves_rows_and_continues_independently() {
        let mut source = output_new(2);
        let first = output_row(1_000, 0x1020);
        output_push(&mut source, &first);
        let expected = source.clone();
        let mut checkpoint = output_checkpoint(&source).expect("nonempty output checkpoints");

        assert_eq!(checkpoint, expected);
        assert_eq!(checkpoint.capacity, source.capacity);
        assert!(checkpoint.addr.capacity() >= checkpoint.capacity);

        let next = output_row(first.t_ns + 1, first.addr + 1);
        output_push(&mut source, &next);
        assert_eq!(checkpoint, expected);
        output_push(&mut checkpoint, &next);
        assert_eq!(checkpoint, source);
    }

    // A row older than the keep time takes no room and is counted apart from overflow; a row at
    // the keep time or later is stored. The checkpoint carries both fields.
    // Mutation: `<` to `<=` or `>` on the keep test; skipped counting overflow; the fields
    // dropped from output_checkpoint.
    #[test]
    fn output_push_skips_rows_older_than_the_keep_time_without_overflow() {
        let mut out = output_new(1);
        out.keep_from_ns = Some(1_000);
        output_push(&mut out, &output_row(999, 0x10));
        assert_eq!((out.t_ns.len(), out.overflow, out.skipped), (0, 0, 1));
        output_push(&mut out, &output_row(1_000, 0x11));
        assert_eq!(
            (out.t_ns.clone(), out.overflow, out.skipped),
            (vec![1_000], 0, 1)
        );
        // Full: an older row is still skipped, not an overflow; a kept row overflows.
        output_push(&mut out, &output_row(0, 0x12));
        assert_eq!((out.t_ns.len(), out.overflow, out.skipped), (1, 0, 2));
        output_push(&mut out, &output_row(1_001, 0x13));
        assert_eq!((out.t_ns.len(), out.overflow, out.skipped), (1, 1, 2));
        let copy = output_checkpoint(&out).expect("checkpoint");
        assert_eq!((copy.keep_from_ns, copy.skipped), (Some(1_000), 2));
        // No keep time: every row is stored, however old.
        let mut all = output_new(2);
        output_push(&mut all, &output_row(i64::MIN, 0x14));
        assert_eq!(
            (all.t_ns.len(), all.skipped, all.keep_from_ns),
            (1, 0, None)
        );
    }

    // Mutation: return None/default from log_checkpoint.
    #[test]
    fn log_checkpoint_preserves_rows_and_continues_independently() {
        let mut source = log_new(2);
        append_log_row(&mut source, 0x2030, 2_000);
        let expected = source.clone();
        let mut checkpoint = log_checkpoint(&source).expect("nonempty log checkpoints");

        assert_eq!(checkpoint, expected);
        assert_eq!(checkpoint.capacity, source.capacity);
        assert!(checkpoint.addr.capacity() >= checkpoint.capacity);

        append_log_row(&mut source, 0x2031, 3_000);
        assert_eq!(checkpoint, expected);
        append_log_row(&mut checkpoint, 0x2031, 3_000);
        assert_eq!(checkpoint, source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_NS: i64 = 86_400 * 1_000_000_000;

    // REQ: OA-TRK-011, OA-TRK-416, OA-TRK-418
    #[test]
    fn check_config_bounds_the_icao_window_and_the_speed_bound_exactly() {
        // Derivation: the ICAO window is over 0 and at most one day, like the plain window; the
        // speed bound is a positive number (infinity, which turns the rule off, is accepted; zero,
        // negative and NaN are refused), each error naming its field.
        for (window, ok) in [
            (-1, false),
            (0, false),
            (1, true),
            (DAY_NS, true),
            (DAY_NS + 1, false),
        ] {
            let c = TrackerConfig {
                init_confirm_window_icao_ns: window,
                ..DEFAULT_CONFIG
            };
            let want = if ok {
                Ok(())
            } else {
                Err(TrackError::BadConfig("init_confirm_window_icao_ns"))
            };
            assert_eq!(check_config(&c), want, "window {window}");
        }
        for (speed, ok) in [
            (f64::NAN, false),
            (-1.0, false),
            (0.0, false),
            (1e-9, true),
            (514.4, true),
            (f64::INFINITY, true),
        ] {
            let c = TrackerConfig {
                max_speed_mps: speed,
                ..DEFAULT_CONFIG
            };
            let want = if ok {
                Ok(())
            } else {
                Err(TrackError::BadConfig("max_speed_mps"))
            };
            assert_eq!(check_config(&c), want, "speed {speed}");
        }
    }

    // Derivation: the ICAO window of a tentative track is the drop age, 60 s (OA-TRK-449, ours: the
    // measured gaps of the real hour keep it), the plain window of the live profile is 20 s, and
    // the drop age is 60 s; all three in nanoseconds, so a change of any one fails here.
    // REQ: OA-TRK-449
    #[test]
    fn the_icao_window_is_the_drop_age_of_sixty_seconds_and_the_live_window_twenty() {
        assert_eq!(DEFAULT_CONFIG.init_confirm_window_icao_ns, 60_000_000_000);
        assert_eq!(DEFAULT_CONFIG.drop_after_ns, 60_000_000_000);
        assert_eq!(crate::params::ADSB_CONFIRM_WINDOW_NS, 20_000_000_000);
    }

    // REQ: OA-TRK-011
    #[test]
    fn check_config_takes_the_default_and_bounds_the_confirmation_window_exactly() {
        // Derivation: the default configuration is valid (3 s window). The window must be over 0
        // and at most one day (86 400 s): 0 and -1 are refused, 1 ns and exactly one day are
        // accepted, one day plus 1 ns is refused, with the error naming the field. A bad value
        // elsewhere (zero tracks) is refused too, so the check is not a constant success.
        assert_eq!(check_config(&DEFAULT_CONFIG), Ok(()));
        for (window, ok) in [
            (i64::MIN, false),
            (-1, false),
            (0, false),
            (1, true),
            (DAY_NS - 1, true),
            (DAY_NS, true),
            (DAY_NS + 1, false),
            (i64::MAX, false),
        ] {
            let c = TrackerConfig {
                init_confirm_window_ns: window,
                ..DEFAULT_CONFIG
            };
            let want = if ok {
                Ok(())
            } else {
                Err(TrackError::BadConfig("init_confirm_window_ns"))
            };
            assert_eq!(check_config(&c), want, "window {window}");
        }
        let c = TrackerConfig {
            max_tracks: 0,
            ..DEFAULT_CONFIG
        };
        assert_eq!(check_config(&c), Err(TrackError::BadConfig("max_tracks")));
    }
}

#[cfg(kani)]
mod proofs;
