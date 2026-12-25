//! CAT020 multilateration target reports as the tracker's measurements, and CAT019 system status
//! messages as a feed health: the pure half. Core (pure): a function of the decoded fields of one
//! record, the system table and the session window; the caller owns every buffer. The shell half
//! (`shell::wam`) decodes the bytes with `oa-asterix`, calls [`report_to_measurement_counted`] and
//! [`status_to_health`] per record, and keeps each system's feed state.
//!
//! A record is routed to its system by its SAC/SIC (I020/010, I019/010). Every admitted report is a
//! [`Measurement`] of the one sensor [`WAM_SENSOR`] (the kind [`ReportKind::Wam`]), whatever the
//! system, so the tracker's pools, budgets and duplicate check see multilateration as one source
//! (OA-TRK-450, OA-TRK-473):
//!
//! | Item | Measurement |
//! |---|---|
//! | I020/041 latitude, longitude, 180/2^25 degrees | `lat_e7`, `lon_e7`, rounded to 1e-7 degree |
//! | I020/140 time of day, 1/128 s | `toa_ns`, the instant nearest the session clock |
//! | I020/220 target address, 24 bits | `addr` |
//! | I020/070 Mode 3/A (V and G clear) | `ident` |
//! | I020/090 flight level (V and G clear), 1/4 FL | `alt_ft = raw * 25` |
//! | I020/105 geometric height, 6.25 ft (no usable flight level) | `alt_ft`, `M_ALT_GEOMETRIC` |
//! | I020/500 subitem 2 sigma X and Y, 0.25 m | position variance, never below the system's own |
//!
//! No velocity is taken (I020/202 is skipped by its length): the tracker's filter makes one from
//! the positions. A multilateration report is not ADS-B, so it carries `M_LOW_QUALITY` as the
//! multilateration reports of the readsb archive do.
//!
//! **Time.** I020/140 carries no date. It is resolved as I048/140 is ([`SessionWindow`]).
//!
//! **Refusals.** Every record is either given a measurement (a report) or counted as admitted (a
//! status message), or counted under exactly one reason of [`WAM_REFUSAL_NAMES`] (a block the
//! decoder refuses counts as one record, under `malformed_block`); nothing is dropped silently. The items a record carries that the measurement does not read are skipped by
//! their length and counted in [`WamCounts::skipped_items`].

mod bytes;

use crate::core::cat048::{FlightLevelField, ModeAField, SessionWindow, TOD_COUNTS_PER_DAY};
use crate::core::types::{Measurement, M_ALT_GEOMETRIC, M_LOW_QUALITY, NONE_I32, NO_IDENT};
use oa_track_core::measurement_check;
use oa_track_core::source_contract::{ReportKind, SourceCounts, NO_SENSOR};

/// The sensor identity of every multilateration report: the one of [`ReportKind::Wam`].
pub const WAM_SENSOR: u16 = ReportKind::Wam.sensor();
/// Limit: systems in a table (a country has a handful; sensor numbers are not per system).
pub const MAX_WAM_SYSTEMS: usize = 64;
/// The smallest position sigma a system may be given or a report may claim, metres (the floor of
/// `PositionAccuracy`, under the best ADS-B class).
pub const MIN_SIGMA_M: f64 = 1.0;
/// The largest position sigma a system may be given, metres (the tracker's own limit is 50 km).
pub const MAX_SIGMA_M: f64 = 50_000.0;
/// A system is lost when more than this many of its status periods have passed with no CAT019
/// message. Ours: no standard sets it (the same stance as `RADAR_LOSS_SCANS`, 3).
pub const WAM_LOSS_PERIODS: i64 = 3;
/// Altitude quantum given with a flight level, feet (the LSB of I020/090).
pub const WAM_ALT_QUANT_FT: u16 = 25;
/// The largest 24-bit target address.
const MAX_ADDRESS: u32 = 0xFF_FFFF;

/// Why a system table was refused (E5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WamError {
    /// More than [`MAX_WAM_SYSTEMS`] systems.
    TooManySystems,
    /// Two entries have one SAC/SIC.
    DuplicateSource,
    /// A sigma outside [`MIN_SIGMA_M`] to [`MAX_SIGMA_M`] or not a number.
    BadSigma,
    /// A status period of zero or less.
    BadPeriod,
}

/// One multilateration system: its data source identifier, the position accuracy it is held to
/// when a report states none (and never claims better than) and the period of its status
/// messages. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WamSystem {
    pub sac: u8,
    pub sic: u8,
    /// Per-axis position sigma, metres.
    pub sigma_m: f64,
    /// Time between CAT019 status messages, ns.
    pub status_period_ns: i64,
}

/// SAC/SIC to system, built once. Fixed capacity; no allocation. A7.2: cold struct.
#[derive(Debug, Clone, PartialEq)]
pub struct WamSystems {
    entries: [Option<WamSystem>; MAX_WAM_SYSTEMS],
    len: usize,
}

impl WamSystems {
    /// Builds the table from `specs`. Refuses more than [`MAX_WAM_SYSTEMS`], a repeated SAC/SIC,
    /// a sigma that is not a number within its limits and a period of zero or less.
    pub fn new(specs: &[WamSystem]) -> Result<Self, WamError> {
        if specs.len() > MAX_WAM_SYSTEMS {
            return Err(WamError::TooManySystems);
        }
        let mut t = WamSystems {
            entries: [None; MAX_WAM_SYSTEMS],
            len: 0,
        };
        for (i, s) in specs.iter().enumerate() {
            if !(MIN_SIGMA_M..=MAX_SIGMA_M).contains(&s.sigma_m) {
                return Err(WamError::BadSigma);
            }
            if s.status_period_ns <= 0 {
                return Err(WamError::BadPeriod);
            }
            if specs
                .iter()
                .take(i)
                .any(|p| p.sac == s.sac && p.sic == s.sic)
            {
                return Err(WamError::DuplicateSource);
            }
            if let Some(slot) = t.entries.get_mut(i) {
                *slot = Some(*s);
            }
            t.len += 1;
        }
        Ok(t)
    }

    /// Number of systems.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the table has no system.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The system `sac`/`sic`.
    pub fn find(&self, sac: u8, sic: u8) -> Option<&WamSystem> {
        self.entries
            .iter()
            .flatten()
            .find(|s| s.sac == sac && s.sic == sic)
    }

    /// The place of system `sac`/`sic` in the table.
    pub fn index_of(&self, sac: u8, sic: u8) -> Option<usize> {
        self.entries
            .iter()
            .position(|s| s.is_some_and(|s| s.sac == sac && s.sic == sic))
    }

    /// The system at place `ix`.
    pub fn get(&self, ix: usize) -> Option<&WamSystem> {
        self.entries.get(ix).and_then(Option::as_ref)
    }
}

/// The decoded fields of one CAT020 record that make a measurement. Plain data (A1); A7.2:
/// transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WamFields {
    pub sac: u8,
    pub sic: u8,
    /// I020/140, 1/128 s since midnight.
    pub time_of_day: Option<u32>,
    /// I020/020 RAB: a report of a field monitor (a fixed transponder), not of a target.
    pub field_monitor: bool,
    /// I020/020 TST: a test target.
    pub test_target: bool,
    /// I020/020 SIM: a simulated target.
    pub simulated: bool,
    /// I020/170 GHO: a ghost target.
    pub ghost: bool,
    /// I020/041 as `(latitude, longitude)` in 1e-7 degree.
    pub position_e7: Option<(i32, i32)>,
    pub mode_a: Option<ModeAField>,
    pub flight_level: Option<FlightLevelField>,
    /// I020/105, 6.25 ft counts.
    pub geometric_height: Option<i16>,
    /// I020/220, 24 bits.
    pub address: Option<u32>,
    /// I020/500 subitem 2 sigma X and sigma Y, 0.25 m counts.
    pub sigma_xy: Option<(u16, u16)>,
    /// Items the record carries that the measurement does not read.
    pub skipped_items: u8,
}

/// The decoded fields of one CAT019 record. Plain data (A1); A7.2: transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusFields {
    pub sac: u8,
    pub sic: u8,
    /// I019/000 as sent.
    pub message_type: u8,
    /// I019/140, 1/128 s since midnight.
    pub time_of_day: Option<u32>,
    /// I019/550: NOGO (two bits), OVL, TSV and TTF, `None` when the item is absent.
    pub status: Option<StatusBits>,
    /// Items the record carries that the status does not read.
    pub skipped_items: u8,
}

/// I019/550 as decoded. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusBits {
    /// 0 operational, 1 degraded, 2 NOGO, 3 undefined.
    pub nogo: u8,
    pub overload: bool,
    pub time_invalid: bool,
    pub test_target_failure: bool,
}

/// What a system's own status says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// Operational, nothing flagged.
    Up,
    /// Degraded (NOGO 1), overloaded, with an invalid time source or a failed test target.
    Degraded,
    /// NOGO (2): the system says it is not operational.
    Down,
}

/// The health I019/550 states: NOGO 2 is down; NOGO 1, an overload, an invalid time source or a
/// failed test target is degraded; else up. `None` for the undefined NOGO code 3, which says
/// nothing.
pub fn status_health(s: &StatusBits) -> Option<Health> {
    match s.nogo {
        2 => Some(Health::Down),
        3 => None,
        1 => Some(Health::Degraded),
        _ if s.overload || s.time_invalid || s.test_target_failure => Some(Health::Degraded),
        _ => Some(Health::Up),
    }
}

/// The reasons a record is refused (the source contract's names, OA-TRK-461), in the order of the
/// indexes below. A report is refused for the first it fails of `unknown_source`,
/// `reference_target`, `simulated_target`, `ghost_target`, `system_nogo`, `missing_position`,
/// `missing_time`, `missing_address`, `out_of_range`, `outside_window` and `after_receipt`; a status
/// message for the first of `unknown_source`, `missing_time`, `out_of_range`, `outside_window`,
/// `bad_status` and `stale_status`. `malformed_block` counts a refused block of a system in the
/// table.
pub const WAM_REFUSAL_NAMES: &[&str] = &[
    "unknown_source",
    "reference_target",
    "missing_position",
    "missing_time",
    "missing_address",
    "out_of_range",
    "outside_window",
    "bad_status",
    "simulated_target",
    "ghost_target",
    "system_nogo",
    "after_receipt",
    "stale_status",
    "malformed_block",
];

/// The number of refusal reasons.
pub const WAM_REASONS: usize = 14;

pub const R_UNKNOWN_SOURCE: usize = 0;
pub const R_REFERENCE_TARGET: usize = 1;
pub const R_MISSING_POSITION: usize = 2;
pub const R_MISSING_TIME: usize = 3;
pub const R_MISSING_ADDRESS: usize = 4;
pub const R_OUT_OF_RANGE: usize = 5;
pub const R_OUTSIDE_WINDOW: usize = 6;
pub const R_BAD_STATUS: usize = 7;
pub const R_SIMULATED_TARGET: usize = 8;
pub const R_GHOST_TARGET: usize = 9;
pub const R_SYSTEM_NOGO: usize = 10;
pub const R_AFTER_RECEIPT: usize = 11;
pub const R_STALE_STATUS: usize = 12;
pub const R_MALFORMED_BLOCK: usize = 13;

/// What the records of a call did. Every record read is in `reports`, in `statuses` or in exactly
/// one refusal count (`records == reports + statuses + the sum of refused`). Plain data (A1);
/// A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WamCounts {
    /// CAT020 and CAT019 records read.
    pub records: u64,
    /// Reports given a measurement.
    pub reports: u64,
    /// Status messages admitted.
    pub statuses: u64,
    /// Refusals by reason, in the order of [`WAM_REFUSAL_NAMES`].
    pub refused: [u64; WAM_REASONS],
    /// Reports written without a Mode 3/A code because it was garbled or not validated.
    pub mode_a_unusable: u64,
    /// Reports written without a barometric altitude because the flight level was garbled or not
    /// validated (the geometric height was used when there was one).
    pub altitude_unusable: u64,
    /// Items of admitted records that were skipped by their length.
    pub skipped_items: u64,
}

impl WamCounts {
    /// The refusals added up.
    pub fn refused_total(&self) -> u64 {
        self.refused.iter().sum()
    }
}

/// Why one record was refused.
fn count_refused(c: &mut WamCounts, reason: usize) {
    if let Some(n) = c.refused.get_mut(reason) {
        *n += 1;
    }
}

/// What the source knows of a report that its bytes do not say. Plain data (A1); A7.2: transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportContext {
    /// When the report was received.
    pub receipt_ns: i64,
    /// The last status of its system was NOGO 2.
    pub system_down: bool,
}

/// One report as a measurement and the two unusable-code flags, or the reason (an index of
/// [`WAM_REFUSAL_NAMES`]) it is refused. The first rule it fails: unknown system, a field monitor
/// or test target, a simulated target, a ghost, a system that says NOGO, no position, no time, no
/// address (address 0 is none), a value out of range (time of day past a day, a position, altitude
/// or code the tracker refuses), time outside the window, time after the receipt (which the
/// session would refuse, as the radar input refuses such a plot).
fn measurement_of(
    f: &WamFields,
    systems: &WamSystems,
    win: &SessionWindow,
    at: ReportContext,
) -> Result<(Measurement, bool, bool), usize> {
    let sys = systems.find(f.sac, f.sic).ok_or(R_UNKNOWN_SOURCE)?;
    if f.field_monitor || f.test_target {
        return Err(R_REFERENCE_TARGET);
    }
    if f.simulated {
        return Err(R_SIMULATED_TARGET);
    }
    if f.ghost {
        return Err(R_GHOST_TARGET);
    }
    if at.system_down {
        return Err(R_SYSTEM_NOGO);
    }
    let (lat_e7, lon_e7) = f.position_e7.ok_or(R_MISSING_POSITION)?;
    let tod = f.time_of_day.ok_or(R_MISSING_TIME)?;
    let addr = f.address.filter(|&a| a != 0).ok_or(R_MISSING_ADDRESS)?;
    if tod >= TOD_COUNTS_PER_DAY || addr > MAX_ADDRESS {
        return Err(R_OUT_OF_RANGE);
    }
    let resolved = win.resolve(tod);
    let (ident, mode_a_bad) = match f.mode_a {
        Some(m) if !(m.garbled || m.not_validated) => (m.code, false),
        Some(_) => (NO_IDENT, true),
        None => (NO_IDENT, false),
    };
    let mut flags = M_LOW_QUALITY;
    let (alt_ft, alt_quant_ft, alt_bad) = match (f.flight_level, f.geometric_height) {
        (Some(l), _) if !(l.garbled || l.not_validated) => {
            (i32::from(l.raw) * 25, WAM_ALT_QUANT_FT, false)
        }
        (level, Some(h)) => {
            flags |= M_ALT_GEOMETRIC;
            // 6.25 ft is 25/4 ft: the product is exact in integers after rounding to the foot.
            (
                (i32::from(h) * 25 + if h >= 0 { 2 } else { -2 }) / 4,
                0,
                level.is_some(),
            )
        }
        (level, None) => (NONE_I32, 0, level.is_some()),
    };
    // The report's own accuracy counts only when it is worse than the system's: a report cannot
    // claim better than the system is held to.
    let own = f.sigma_xy.map_or((0.0, 0.0), |(x, y)| {
        (f64::from(x) * 0.25, f64::from(y) * 0.25)
    });
    let (sx, sy) = (
        oa_math::max_f64(own.0, sys.sigma_m),
        oa_math::max_f64(own.1, sys.sigma_m),
    );
    let m = Measurement {
        // A time outside the window is checked after the other values, so the reason is the first
        // rule of the list that the record fails.
        toa_ns: resolved.unwrap_or(0),
        pos_cov_m2: [(sx * sx) as f32, 0.0, (sy * sy) as f32],
        vel_cov_m2s2: [0.0; 3],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7,
        lon_e7,
        alt_ft,
        vrate_fpm: NONE_I32,
        addr,
        alt_quant_ft,
        sensor: WAM_SENSOR,
        ident,
        flags,
        category: 0,
        vel_lag_s: 0.0,
    };
    measurement_check(&m).map_err(|_| R_OUT_OF_RANGE)?;
    if resolved.ok_or(R_OUTSIDE_WINDOW)? > at.receipt_ns {
        return Err(R_AFTER_RECEIPT);
    }
    Ok((m, mode_a_bad, alt_bad))
}

/// The sensor a record of system `sac`/`sic` is counted under: [`WAM_SENSOR`] for a system in the
/// table, [`NO_SENSOR`] for one not in it.
fn sensor_of(systems: &WamSystems, sac: u8, sic: u8) -> u16 {
    if systems.find(sac, sic).is_some() {
        WAM_SENSOR
    } else {
        NO_SENSOR
    }
}

/// Makes one report a measurement, or counts why not, in `c` and under its sensor in `per`
/// (`records == reports + statuses + each refusal` holds for every sensor of `per` as for `c`).
/// Returns the measurement of an admitted report.
pub fn report_to_measurement_counted(
    f: &WamFields,
    systems: &WamSystems,
    win: &SessionWindow,
    at: ReportContext,
    c: &mut WamCounts,
    per: &mut SourceCounts,
) -> Option<Measurement> {
    c.records += 1;
    let sensor = sensor_of(systems, f.sac, f.sic);
    match measurement_of(f, systems, win, at) {
        Ok((m, mode_a_bad, alt_bad)) => {
            c.reports += 1;
            c.mode_a_unusable += u64::from(mode_a_bad);
            c.altitude_unusable += u64::from(alt_bad);
            c.skipped_items += u64::from(f.skipped_items);
            per.note_admitted(sensor);
            Some(m)
        }
        Err(reason) => {
            count_refused(c, reason);
            per.note_refused(sensor, reason);
            None
        }
    }
}

/// Counts a block of system `sac`/`sic` that the decoder refused, as one record of it.
pub fn count_lost_block(
    systems: &WamSystems,
    sac: u8,
    sic: u8,
    c: &mut WamCounts,
    per: &mut SourceCounts,
) {
    c.records += 1;
    count_refused(c, R_MALFORMED_BLOCK);
    per.note_refused(sensor_of(systems, sac, sic), R_MALFORMED_BLOCK);
}

/// Admits or refuses one status message, counted in `c` and under its sensor in `per`. Returns
/// the system's health when the message states one (the time of applicability of the message is
/// returned with it). A message is refused for the first of: unknown system, no time, a time of
/// day past a day, time outside the window, a time later than its receipt at `receipt_ns`, a
/// message type outside 1 to 3 or an undefined NOGO code, a time older than `newest_ns` (the newest message applied for the system). A message with
/// no I019/550 is admitted (it shows the system is alive) and states no health.
pub fn status_to_health(
    f: &StatusFields,
    systems: &WamSystems,
    win: &SessionWindow,
    receipt_ns: i64,
    newest_ns: Option<i64>,
    c: &mut WamCounts,
    per: &mut SourceCounts,
) -> Option<(i64, Option<Health>)> {
    c.records += 1;
    let sensor = sensor_of(systems, f.sac, f.sic);
    let verdict: Result<(i64, Option<Health>), usize> = (|| {
        systems.find(f.sac, f.sic).ok_or(R_UNKNOWN_SOURCE)?;
        let tod = f.time_of_day.ok_or(R_MISSING_TIME)?;
        if tod >= TOD_COUNTS_PER_DAY {
            return Err(R_OUT_OF_RANGE);
        }
        let at = win.resolve(tod).ok_or(R_OUTSIDE_WINDOW)?;
        // Applied, a time still to come would make every true status until then a stale one.
        if at > receipt_ns {
            return Err(R_AFTER_RECEIPT);
        }
        if !(1..=3).contains(&f.message_type) {
            return Err(R_BAD_STATUS);
        }
        let health = match &f.status {
            Some(s) => Some(status_health(s).ok_or(R_BAD_STATUS)?),
            None => None,
        };
        if newest_ns.is_some_and(|n| at < n) {
            return Err(R_STALE_STATUS);
        }
        Ok((at, health))
    })();
    match verdict {
        Ok(v) => {
            c.statuses += 1;
            c.skipped_items += u64::from(f.skipped_items);
            per.note_admitted(sensor);
            Some(v)
        }
        Err(reason) => {
            count_refused(c, reason);
            per.note_refused(sensor, reason);
            None
        }
    }
}
