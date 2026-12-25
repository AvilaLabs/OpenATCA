//! ADS-B position validation in the running session (row w4-15, OA-REG-105 to 107). Shell (B1,
//! B3, B7).
//!
//! With radar fusion on (OA-REG-098), the fusion records every ADS-B report that reaches its
//! tracker and every radar plot it assigns to an address-keyed track, in the order and at the time
//! it applies them (`oa_track::fusion::CheckEvent`, OA-TRK-452). This feeds them to the library
//! check (`oa_adsb_check`, OA-TRK-425 to 428): each plot is compared with the newest report of the
//! same address, and the verdict table says which aircraft are suspect. The check describes only.
//! It changes no track, no report and no alert; the scope shows a mark and, where several aircraft
//! fail together, an area (`crate::interference`).
//!
//! Nothing here reads a clock or a file: the result is a function of the fusion's inputs, so a
//! replay of the input log gives it again. Tables are reserved in [`AdsbCheck::new`].
//!
//! # What the check is given
//!
//! * The radar sigmas are those of the session's sensor profile (`crate::radar_fusion`: range
//!   70 m, azimuth 0.08 degree, EUROCONTROL 1997 MSSR as quoted in NLR-CR-2004-472), taken from the
//!   fusion's own site list. The site table's `bias_range_m` and `bias_az_deg` columns are not
//!   used and the sites' bias bounds are 0: the fusion applies no registration here and no sourced
//!   residual bound exists, so a radar with an offset shows as disagreement (see the measurement
//!   notes of OA-REG-105).
//! * The report's 95% radius is the position sigma of its measurement times 2.4477. The session
//!   gives a report with no stated accuracy the sigma of the NACp 5 bound (378.307 m, flagged low
//!   quality); that figure cannot be told from a real NACp 5, so a report with exactly it is given
//!   no radius and the library refuses it (`RadiusMissing`), never read as a figure.
//! * Reports carry no NIC, NACp or NUCp of their own: the accuracy enters the session only as that
//!   sigma and the one low-quality flag (NACp under 8, NIC under 7, SIL under 3, version under 2,
//!   or any of them unknown). Integrity loss is therefore the flag going from clear to set between
//!   two reports of one aircraft within [`HOLD_NS`].
//!
//! # What makes an aircraft suspect
//!
//! A radar's own azimuth or range offset looks like a displaced ADS-B position to that radar, so one
//! radar's disagreement is not evidence against a report. A spoofed or faulty position is displaced
//! the same way against every radar; a radar offset is displaced differently for each. A result
//! outside its bound therefore counts toward a suspect only if either
//!
//! * a second radar, within [`PAIR_NS`], also found the report outside its bound, the two
//!   displacement vectors (plot less report, east and north) agree within their combined error, so
//!   that one displaced position explains both, and no other radar's result within [`PAIR_NS`],
//!   inside its bound or not, has a displacement that disagrees with them; or
//! * the radar's registration is estimated, applied and established (`site_bias`), and the result
//!   is outside the bound that includes the registration's own uncertainty.
//!
//! Any other outside result is counted (`unconfirmed_single_radar`, or `radars_inconsistent` when
//! another radar also found it outside without agreeing) and recorded as nothing: it neither counts toward a
//! suspect nor clears one.
//!
//! # Thresholds
//!
//! None is sourced; each is ours and says why. The gate, window and count are not tuned to a data
//! set: they were fixed before the first measurement (OA-REG-105).

use oa_adsb_check::{
    CheckTable, Config, Plot, Refusal, RefusalCounts, Report, Residual, State, Velocity,
    RADIUS_95_PER_SIGMA,
};
use oa_track::fusion::CheckEvent;
use oa_track::fusion_params::{REG_RATE_ARM_SIGMA_AZ_DEG, REG_RATE_ARM_SIGMA_M};
use oa_track::radar::{plot_convert, radar_geom, RadarPlot, RadarSite, NONE_ALT, NO_BIAS};
use oa_track::registration::RegState;
use oa_track::{Measurement, M_HAS_VEL, M_LOW_QUALITY, NONE_I32, NO_ADDR};

use crate::interference::{Area, AreaKind, GridCounts, Interference};
pub(crate) mod bytes;
/// Aircraft the verdict table and the table of newest reports hold. The library's measured size
/// (a full table: `crates/oa-adsb-check/tests/measure.rs`).
pub const TABLE_SIZE: usize = 12_288;
/// How long a report waits for a plot, and how long an integrity drop looks back, nanoseconds. Ours:
/// 60 s, a few scans of the slowest radar, the same as the stale time.
pub const HOLD_NS: i64 = 60_000_000_000;
/// How far apart in time two radars' results may be for one displaced position to explain both,
/// nanoseconds. Ours: 15 s, a scan of the slowest radar (12 s) and a little more.
pub const PAIR_NS: u64 = 15_000_000_000;
/// Radars remembered for each aircraft (the newest result of each).
const SEEN: usize = 4;
/// Room for the events of one frame: the fusion's two queues (16,384 each) between them.
pub const EVENT_ROOM: usize = 32_768;

/// The radars' clocks are judged at the end of each span of this length, on the plots compared in it
/// and in the one before it, or in more when those give no answer (OA-REG-098).
const CLOCK_SPAN_NS: i64 = 30_000_000_000;
/// The fewest plots on which one is judged. While the last two spans give no answer, up to
/// [`CLOCK_MAX_SPANS`] count together: 5 minutes, after which the oldest go.
const CLOCK_MIN_RESULTS: u32 = 20;
const CLOCK_MAX_SPANS: usize = 10;
/// The clock is slow when the plots are ahead of the reports by more than this, seconds, with
/// [`CLOCK_SIGMAS`] of the estimate's own error taken off. Ours: 14 CFR 91.227(e) allows an ADS-B
/// position 0.6 s of latency it does not make up for, which looks the same.
const CLOCK_AHEAD_S: f64 = 0.6;
const CLOCK_SIGMAS: f64 = 3.0;
/// It is right again when the plots are ahead by less than this, and with the error added still by less
/// than [`CLOCK_AHEAD_S`]. Between the two figures the last judgement stands, so that a radar near one of
/// them does not come and go. Ours.
const CLOCK_RIGHT_S: f64 = 0.4;
/// Radars whose plots are ahead by as much as each other to within this, seconds, have one cause. Ours.
const CLOCK_ALIKE_S: f64 = 0.5;
/// The fewest radars ahead alike that are not named themselves. Ours.
const CLOCK_ALIKE_MIN: usize = 3;
/// A plot is compared for its radar's clock with a report up to this far from it in time: the 10 s a late
/// plot may have (OA-TRK-088) and the second between two reports.
const CLOCK_CONFIG: Config = Config {
    max_age_ns: 11_000_000_000,
    ..CONFIG
};
/// A plot of a radar-only track is taken for a second sight of an aircraft that reports ADS-B when that
/// is the only one within this distance of it, metres, and this height, feet: what an aircraft at 300 m/s
/// flies in the 10 s of the oldest plot used, and three steps of Mode C. Ours.
const LONE_REACH_M: f64 = 3_000.0;
const LONE_HEIGHT_FT: f64 = 300.0;

/// The library's thresholds, all ours (see the module text).
pub const CONFIG: Config = Config {
    // Four sigmas of the root sum square of the radar and report errors, in range and in azimuth
    // separately: about 1 result in 15,000 outside by chance for each axis with Gaussian errors,
    // and the report's radius is a bound, so its real error is smaller.
    gate_sigmas: 4.0,
    // The newest 8 results; at 4 outside an aircraft is suspect. Half of a window, so one garbled
    // plot or two never mark an aircraft, and 8 results are a minute or so of one radar.
    window: 8,
    bad_needed: 4,
    // A plot and the report it is carried from may differ by 3 s (1 Hz reports; at 250 m/s a
    // turn of 3 degrees a second moves the carried position 56 m, under the radar's own error).
    max_age_ns: 3_000_000_000,
    // A report with no velocity cannot be carried: 0.5 s is 125 m at 250 m/s.
    stationary_age_ns: 500_000_000,
    // The NACp 1 bound, 10 NM (DO-260B): a stated radius above it is not a position figure.
    max_radius_95_m: 18_520.0,
    // No result for 60 s: a suspect is then shown as a stale suspect.
    stale_after_ns: HOLD_NS as u64,
};

/// The sigma, metres, the session gives a report with no stated accuracy
/// (`PositionAccuracy::UNKNOWN`: the NACp 5 bound, 926 m, over 2.4477).
const UNKNOWN_SIGMA_M: f64 = 378.307;

/// What the check did with what the fusion gave it. Plain data (A1); A7.2: cold struct. Counts
/// saturate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckCounts {
    /// Plots assigned to address-keyed tracks. Each ends in exactly one of the next six:
    /// `checked + no_report_in_window + refused + not_comparable + unconfirmed_single_radar +
    /// radars_inconsistent`.
    pub plots_seen: u64,
    /// Compared with a report and recorded: inside the bound, or outside it and confirmed.
    pub checked: u64,
    /// Of those, plots outside the bound in range or azimuth and confirmed (the next two).
    pub checked_outside: u64,
    /// Outside, confirmed by a second radar whose displacement agrees.
    pub confirmed_by_radars: u64,
    /// Outside, from a radar whose registration is established (bound includes its uncertainty).
    pub confirmed_by_registration: u64,
    /// Outside, from one radar that is not registered, with no other radar's displacement within
    /// [`PAIR_NS`]. Recorded as nothing.
    pub unconfirmed_single_radar: u64,
    /// Outside, from an unregistered radar, where another radar's displacement within [`PAIR_NS`]
    /// does not agree with it. Recorded as nothing.
    pub radars_inconsistent: u64,
    /// Aircraft with a result (checked or not), counted once while a report of them is held.
    pub aircraft_with_results: u64,
    /// Of those, aircraft that had results from two radars within [`PAIR_NS`] of each other: the
    /// coverage the two-radar rule needs.
    pub aircraft_with_two_radars: u64,
    /// The aircraft had no report, or none within the library's age limits of the plot.
    pub no_report_in_window: u64,
    /// Refused by the library for another reason (counted by reason in `library`).
    pub refused: u64,
    /// A plot the check cannot place: a radar the site list does not have, or a negative time.
    pub not_comparable: u64,
    /// Reports that reached the tracker. Each is in exactly one of the next four or waiting:
    /// `compared + no_plot_in_window + not_held + held`.
    pub reports_seen: u64,
    /// Reports that left the table after at least one plot was compared with them.
    pub reports_compared: u64,
    /// Reports that left it with no plot compared: replaced or too old.
    pub reports_no_plot_in_window: u64,
    /// Reports that could not be kept: the table was full or the time was negative.
    pub reports_not_held: u64,
    /// Reports in the table now.
    pub reports_held: u64,
    /// Events the fusion could not record (its table was full).
    pub events_lost: u64,
    /// Aircraft that became suspect (not counting a suspect that stayed one).
    pub suspects_begun: u64,
    /// Reports that fail the 91.227 bar after one within [`HOLD_NS`] that met it.
    pub integrity_drops: u64,
}

impl CheckCounts {
    const ZERO: CheckCounts = CheckCounts {
        plots_seen: 0,
        checked: 0,
        checked_outside: 0,
        confirmed_by_radars: 0,
        confirmed_by_registration: 0,
        unconfirmed_single_radar: 0,
        radars_inconsistent: 0,
        aircraft_with_results: 0,
        aircraft_with_two_radars: 0,
        no_report_in_window: 0,
        refused: 0,
        not_comparable: 0,
        reports_seen: 0,
        reports_compared: 0,
        reports_no_plot_in_window: 0,
        reports_not_held: 0,
        reports_held: 0,
        events_lost: 0,
        suspects_begun: 0,
        integrity_drops: 0,
    };
}

/// What the check publishes on a frame. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, PartialEq)]
pub struct AdsbCheckFrame {
    pub counts: CheckCounts,
    /// The library's counts: results accepted and inputs refused, by reason.
    pub library: RefusalCounts,
    /// Aircraft now suspect, and now stale suspects (a suspect that has lost radar).
    pub suspects: u32,
    pub stale_suspects: u32,
    /// The addresses that carry the doubt mark (every suspect and stale suspect), ascending.
    pub doubt: Vec<u32>,
    /// The areas now (OA-REG-107), by cell then kind, and the active ones past the list's bound.
    pub areas: Vec<Area>,
    pub areas_unlisted: u32,
    /// What the grid counted.
    pub grid: GridCounts,
}

/// The newest report of one aircraft and what became of it. A7.2: cold struct (reserved table).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Held {
    report: Report,
    lat_e7: i32,
    lon_e7: i32,
    used: bool,
    low_quality: bool,
    /// The newest result of each radar that has one for this aircraft; kept across its reports.
    seen: [Seen; SEEN],
    any_result: bool,
    two_radars: bool,
}

/// One radar's newest result for one aircraft. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy)]
struct Seen {
    /// `u16::MAX` for an empty slot.
    radar: u16,
    time_ns: u64,
    /// The result was outside its bound.
    outside: bool,
    /// The plot less the report, metres east and north, and the covariance of the radar's own
    /// noise there (east-east, east-north, north-north, m^2).
    east: f64,
    north: f64,
    cov: [f64; 3],
}

const NO_SEEN: Seen = Seen {
    radar: u16::MAX,
    time_ns: 0,
    outside: false,
    east: 0.0,
    north: 0.0,
    cov: [0.0; 3],
};

/// A radar's registration as the check uses it. Plain data (A1); A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteBias {
    /// The estimate the fusion subtracts from a plot's range (metres) and azimuth (degrees).
    pub range_m: f64,
    pub az_deg: f64,
    /// Its one-sigma uncertainty.
    pub range_sigma_m: f64,
    pub az_sigma_deg: f64,
}

/// The registration of a radar if it is established by the registration's own rule
/// (`oa_track::registration`): the estimate has been used, is not held suspect, is not stuck beyond
/// reach, and its uncertainty is within the figures the estimator itself takes as established
/// (`REG_RATE_ARM_SIGMA_M`, `REG_RATE_ARM_SIGMA_AZ_DEG`); otherwise `None`.
pub fn site_bias(state: &RegState) -> Option<SiteBias> {
    let range_sigma_m = oa_ieee::sqrt(state.var_range_m2.max(0.0));
    let az_sigma_deg = oa_ieee::sqrt(state.var_az_deg2.max(0.0));
    let established = state.used > 0
        && !state.suspect
        && !state.not_converging
        && range_sigma_m <= REG_RATE_ARM_SIGMA_M
        && az_sigma_deg <= REG_RATE_ARM_SIGMA_AZ_DEG;
    established.then_some(SiteBias {
        range_m: state.range_m,
        az_deg: state.az_deg,
        range_sigma_m,
        az_sigma_deg,
    })
}

/// How far ahead of the reports a radar's plots are, in seconds of each aircraft's own flight: the
/// sums of a straight-line fit of what a plot is off by on how fast the aircraft moves, in range and
/// in azimuth, each over its sigma and with a constant of its own. So a radar with a range or
/// azimuth offset, which does not follow the aircraft, is not taken for one with a slow clock.
/// Plain data (A1); A7.2: cold struct, one a radar.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ClockFit {
    n: u32,
    /// The rate and the difference of each axis, summed: range, azimuth.
    rate: [f64; 2],
    diff: [f64; 2],
    /// Products summed over both axes: rate and rate, rate and difference, difference and
    /// difference.
    products: [f64; 3],
}

impl ClockFit {
    /// Adds one result: `(rate, difference)` in range and in azimuth, each over its sigma.
    fn add(&mut self, axes: [(f64, f64); 2]) {
        self.n = self.n.saturating_add(1);
        for ((rate, diff), (r, d)) in self.rate.iter_mut().zip(&mut self.diff).zip(axes) {
            *rate += r;
            *diff += d;
            for (sum, product) in self.products.iter_mut().zip([r * r, r * d, d * d]) {
                *sum += product;
            }
        }
    }

    /// How far ahead the plots are, seconds, and the error of that, one sigma; the scatter of the
    /// plots about the line counts where it is more than their sigmas say. `None` with too few
    /// results, or aircraft that all fly alike, which an offset of the radar would explain as well.
    fn ahead_s(&self) -> Option<(f64, f64)> {
        if self.n < CLOCK_MIN_RESULTS {
            return None;
        }
        let n = f64::from(self.n);
        let [mut rr, mut rd, mut dd] = self.products;
        for (r, d) in self.rate.iter().zip(&self.diff) {
            rr -= r * r / n;
            rd -= r * d / n;
            dd -= d * d / n;
        }
        if rr.is_nan() || rr <= 0.0 {
            return None;
        }
        let ahead = rd / rr;
        // Two constants and the slope are fitted.
        let scatter = (dd - ahead * rd) / (2.0 * n - 3.0);
        let sigma = oa_ieee::sqrt(oa_math::max_f64(scatter, 1.0) / rr);
        (ahead.is_finite() && sigma.is_finite()).then_some((ahead, sigma))
    }

    /// The results of both together.
    fn with(&self, other: &Self) -> Self {
        let sum = |a: &[f64; 2], b: &[f64; 2]| [a[0] + b[0], a[1] + b[1]];
        let ([a, b, c], [d, e, f]) = (self.products, other.products);
        Self {
            n: self.n.saturating_add(other.n),
            rate: sum(&self.rate, &other.rate),
            diff: sum(&self.diff, &other.diff),
            products: [a + d, b + e, c + f],
        }
    }
}

/// What the positions say of a radar's clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClockSays {
    /// Nothing: too few plots to compare in the last [`CLOCK_MAX_SPANS`] spans, or none that decide.
    #[default]
    CannotTell,
    /// The plots lie where the aircraft were at the times the radar states.
    Right,
    /// They lie ahead: the clock is slow, so a plot states a time before its own.
    Slow,
}

/// The clock of one radar: the results of the span now running and of those before it, and the last
/// judgement. Plain data (A1); A7.2: cold struct, one a radar.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Clock {
    /// The span now running and the last ones, newest first, of which `held` are over.
    spans: [ClockFit; CLOCK_MAX_SPANS],
    held: usize,
    /// The spans since the last judgement of a right clock.
    since_right: usize,
    says: ClockSays,
    /// How far ahead the plots were at the last judgement that gave an answer, seconds.
    ahead_s: f64,
}

/// What a fit says: slow, right, or with a figure between the two limits nothing.
fn clock_answer((ahead, sigma): (f64, f64)) -> Option<ClockSays> {
    let error = CLOCK_SIGMAS * sigma;
    if ahead - error > CLOCK_AHEAD_S {
        Some(ClockSays::Slow)
    } else if ahead < CLOCK_RIGHT_S && ahead + error < CLOCK_AHEAD_S {
        Some(ClockSays::Right)
    } else {
        None
    }
}

impl Clock {
    /// The results of the span now running.
    fn now(&mut self) -> &mut ClockFit {
        let [now, ..] = &mut self.spans;
        now
    }

    /// Judges the spans held and begins the next: the last two, and while they give no answer one more,
    /// to all of them. The shortest that answers stands, since the older spans can be of the clock as it
    /// was. With no answer a slow clock stays slow; a right one is believed for [`CLOCK_MAX_SPANS`] spans.
    fn turn(&mut self) {
        self.since_right = self.since_right.saturating_add(1);
        let mut sum = ClockFit::default();
        // The newest span with results: a right clock is believed from then.
        let mut newest = None;
        for (back, span) in self.spans.iter().enumerate().take(self.held + 1) {
            sum = sum.with(span);
            if sum.n > 0 {
                newest = newest.or(Some(back));
            }
            if back == 0 && self.held > 0 {
                continue;
            }
            let Some(fit) = sum.ahead_s() else { continue };
            if let Some(says) = clock_answer(fit) {
                (self.says, self.ahead_s) = (says, fit.0);
                if says == ClockSays::Right {
                    self.since_right = newest.unwrap_or(0).saturating_sub(1);
                }
                break;
            }
        }
        if self.says == ClockSays::Right && self.since_right >= CLOCK_MAX_SPANS {
            self.says = ClockSays::CannotTell;
        }
        self.held = (self.held + 1).min(CLOCK_MAX_SPANS - 1);
        self.spans.rotate_right(1);
        *self.now() = ClockFit::default();
    }
}

/// How far ahead the plots of most radars are, seconds, when they are ahead alike, and how many are: at
/// least two slow ones within [`CLOCK_ALIKE_S`] of the middle one, and more than half of the radars
/// judged. The reports' times explain it as well as a clock of each. `ahead` is room for the figures.
fn ahead_alike(clocks: &[Clock], ahead: &mut Vec<f64>) -> Option<(f64, usize)> {
    let judged = clocks
        .iter()
        .filter(|c| c.says != ClockSays::CannotTell)
        .count();
    ahead.clear();
    ahead.extend(
        clocks
            .iter()
            .filter(|c| c.says == ClockSays::Slow)
            .map(|c| c.ahead_s),
    );
    ahead.sort_unstable_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    let middle = ahead.get(ahead.len() / 2).copied()?;
    let alike = ahead
        .iter()
        .filter(|a| (*a - middle).abs() <= CLOCK_ALIKE_S)
        .count();
    (alike >= 2 && alike * 2 > judged).then_some((middle, alike))
}

/// What a result adds to its radar's [`ClockFit`]; nothing when the report gives no velocity.
fn clock_axes(held: &Held, plot: &Plot, r: &Residual) -> Option<[(f64, f64); 2]> {
    let v = held.report.velocity?;
    let cos_e = elevation_cos(held, plot, r);
    let ground = r.predicted_range_m.max(1.0) * cos_e;
    let (s, c) = oa_math::sin_cos(r.predicted_azimuth_rad);
    let radial = (v.east_mps * s + v.north_mps * c) * cos_e;
    let across = (v.east_mps * c - v.north_mps * s) / ground;
    Some([
        (
            radial / plot.range_sigma_m,
            r.range_diff_m / plot.range_sigma_m,
        ),
        (
            across / plot.azimuth_sigma_rad,
            r.azimuth_diff_rad / plot.azimuth_sigma_rad,
        ),
    ])
}

/// Degrees of latitude in a metre, in the unit of [`Measurement::lat_e7`].
const E7_PER_M: f64 = 1.0e7 / 111_200.0;

/// Whether the aircraft of `held` can be the one a plot `p` at `(lat, lon)` (1e-7 degree) shows: its
/// report, carried to the plot's time, is within [`LONE_REACH_M`], and its height, if it gives one,
/// within [`LONE_HEIGHT_FT`].
fn can_be_at(held: &Held, (lat, lon): (i32, i32), p: &RadarPlot) -> bool {
    let age_ns = p
        .time_ns
        .saturating_sub(i64::try_from(held.report.time_ns).unwrap_or(i64::MAX));
    let age_s = oa_math::clamp_f64(age_ns as f64 / 1e9, -60.0, 60.0);
    let (east, north) = held
        .report
        .velocity
        .map_or((0.0, 0.0), |v| (v.east_mps * age_s, v.north_mps * age_s));
    let (_, cos_lat) = oa_math::sin_cos((f64::from(lat) / 1e7).to_radians());
    let dy = f64::from(lat) / E7_PER_M - f64::from(held.lat_e7) / E7_PER_M - north;
    let dx = (f64::from(lon) - f64::from(held.lon_e7)) / E7_PER_M * cos_lat - east;
    let height = held
        .report
        .altitude_ft
        .is_none_or(|ft| (ft - f64::from(p.alt_ft)).abs() <= LONE_HEIGHT_FT);
    height && oa_math::hypot(dx, dy) <= LONE_REACH_M
}

/// The session's ADS-B position check. A7.2: cold struct (one per session).
pub struct AdsbCheck {
    sites: Vec<RadarSite>,
    table: Box<CheckTable<TABLE_SIZE>>,
    /// The newest report of each aircraft, ascending by address.
    held: Vec<Held>,
    /// The registration of each radar, by the fusion's source ordinal, set each frame.
    bias: Vec<Option<SiteBias>>,
    /// The clock of each radar, by the same ordinal, and when the span they are judged on began.
    clocks: Vec<Clock>,
    clocks_since_ns: Option<i64>,
    /// How far ahead most radars' plots are alike (see [`ahead_alike`]), and room to work it out.
    alike: Option<(f64, usize)>,
    ahead: Vec<f64>,
    /// The aircraft of `held` by latitude, for the plots of radar-only tracks; made when one needs it.
    by_lat: Vec<(i32, u32)>,
    by_lat_made: bool,
    /// The addresses now suspect or stale suspect, ascending.
    flagged: Vec<u32>,
    grid: Interference,
    counts: CheckCounts,
    now_ns: i64,
}

fn to_u64(t: i64) -> Option<u64> {
    u64::try_from(t).ok()
}

/// A report from a measurement the tracker took, or `None` for a negative time.
fn report_of(m: &Measurement) -> Option<Report> {
    let sigma = oa_ieee::sqrt(f64::from(m.pos_cov_m2[0]).max(0.0));
    let radius = ((sigma - UNKNOWN_SIGMA_M).abs() > 0.01).then_some(sigma * RADIUS_95_PER_SIGMA);
    Some(Report {
        address: m.addr,
        time_ns: to_u64(m.toa_ns)?,
        latitude_deg: f64::from(m.lat_e7) / 1.0e7,
        longitude_deg: f64::from(m.lon_e7) / 1.0e7,
        altitude_ft: (m.alt_ft != NONE_I32).then(|| f64::from(m.alt_ft)),
        velocity: (m.flags & M_HAS_VEL != 0).then(|| Velocity {
            east_mps: f64::from(m.vel_east_mps),
            north_mps: f64::from(m.vel_north_mps),
        }),
        radius_95_m: radius,
    })
}

/// A plot of `site`, or `None` for a negative time. With the radar's registration the plot is
/// corrected as the fusion corrects it and the bias bound is the gate times the estimate's
/// uncertainty; without, the bound is 0.
fn plot_of(site: &RadarSite, p: &RadarPlot, bias: Option<&SiteBias>) -> Option<Plot> {
    let (d_range, d_az, range_bound, az_bound) = match bias {
        Some(b) => (
            b.range_m,
            b.az_deg,
            CONFIG.gate_sigmas * b.range_sigma_m,
            (CONFIG.gate_sigmas * b.az_sigma_deg).to_radians(),
        ),
        None => (0.0, 0.0, 0.0, 0.0),
    };
    let az = oa_math::rem_euclid(p.az_deg - d_az, 360.0).to_radians();
    Some(Plot {
        site_latitude_deg: site.lat_deg,
        site_longitude_deg: site.lon_deg,
        site_height_m: site.height_m,
        time_ns: to_u64(p.time_ns)?,
        range_m: p.range_m - d_range,
        azimuth_rad: if az < core::f64::consts::TAU { az } else { 0.0 },
        height_ft: (p.alt_ft != NONE_ALT).then(|| f64::from(p.alt_ft)),
        range_sigma_m: site.sigma_range_m,
        azimuth_sigma_rad: site.sigma_az_deg.to_radians(),
        range_bias_bound_m: range_bound,
        azimuth_bias_bound_rad: az_bound,
    })
}

/// What the judge made of one result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Inside the bound.
    Inside,
    /// Outside, and a second radar's displacement agrees.
    ConfirmedByRadars,
    /// Outside, from a radar with established registration.
    ConfirmedByRegistration,
    /// Outside, from one radar with nothing to confirm it.
    UnconfirmedSingleRadar,
    /// Outside, and another radar's displacement does not agree.
    RadarsInconsistent,
}

impl Verdict {
    /// What the table records: inside, outside, or nothing.
    fn recorded(self) -> Option<bool> {
        match self {
            Verdict::Inside => Some(false),
            Verdict::ConfirmedByRadars | Verdict::ConfirmedByRegistration => Some(true),
            Verdict::UnconfirmedSingleRadar | Verdict::RadarsInconsistent => None,
        }
    }
}

/// The verdict and what it newly shows of the aircraft's coverage.
#[derive(Debug, Clone, Copy)]
struct Judgement {
    verdict: Verdict,
    first_result: bool,
    first_two_radars: bool,
}

/// The cosine of the elevation the heights give the aircraft from the radar.
fn elevation_cos(held: &Held, plot: &Plot, r: &Residual) -> f64 {
    let height_m = plot
        .height_ft
        .or(held.report.altitude_ft)
        .map_or(0.0, |ft| ft * 0.3048)
        - plot.site_height_m;
    let range = r.predicted_range_m.max(1.0);
    let sin_e = oa_math::clamp_f64(height_m / range, -0.99, 0.99);
    oa_ieee::sqrt(1.0 - sin_e * sin_e)
}

/// The plot's displacement from the carried report, metres east and north, with the covariance of
/// the radar's own noise there (the plot's sigmas, and the registration's where it is applied).
/// The range difference is slant; it is taken to the ground by the elevation the heights give.
fn displacement(held: &Held, plot: &Plot, r: &Residual) -> (f64, f64, [f64; 3]) {
    let cos_e = elevation_cos(held, plot, r);
    let ground = r.predicted_range_m.max(1.0) * cos_e;
    let (s, c) = oa_math::sin_cos(r.predicted_azimuth_rad);
    let (radial, cross) = (r.range_diff_m / cos_e, r.azimuth_diff_rad * ground);
    let (u, v) = ((s, c), (c, -s));
    let sigma_r = oa_math::hypot(
        plot.range_sigma_m,
        plot.range_bias_bound_m / CONFIG.gate_sigmas,
    ) / cos_e;
    let sigma_t = oa_math::hypot(
        plot.azimuth_sigma_rad,
        plot.azimuth_bias_bound_rad / CONFIG.gate_sigmas,
    ) * ground;
    let (vr, vt) = (sigma_r * sigma_r, sigma_t * sigma_t);
    (
        radial * u.0 + cross * v.0,
        radial * u.1 + cross * v.1,
        [
            vr * u.0 * u.0 + vt * v.0 * v.0,
            vr * u.0 * u.1 + vt * v.0 * v.1,
            vr * u.1 * u.1 + vt * v.1 * v.1,
        ],
    )
}

/// Whether two radars' displacements are one displacement of the position: their difference is
/// within the gate, in sigmas, of the radars' combined noise and twice the report's own variance.
fn displacements_agree(
    (e1, n1, c1): (f64, f64, [f64; 3]),
    other: &Seen,
    position_sigma_m: f64,
) -> bool {
    let var = 2.0 * position_sigma_m * position_sigma_m;
    let (cxx, cxy, cyy) = (
        c1[0] + other.cov[0] + var,
        c1[1] + other.cov[1],
        c1[2] + other.cov[2] + var,
    );
    let det = cxx * cyy - cxy * cxy;
    if det.is_nan() || det <= 0.0 {
        return false;
    }
    let (dx, dy) = (e1 - other.east, n1 - other.north);
    let m2 = (cyy * dx * dx - 2.0 * cxy * dx * dy + cxx * dy * dy) / det;
    m2 <= CONFIG.gate_sigmas * CONFIG.gate_sigmas
}

/// Judges one result of `radar` for the aircraft of `held`: records it among the radars' newest
/// results and says whether it counts (see the module text).
fn judge(held: &mut Held, radar: u16, plot: &Plot, r: &Residual, registered: bool) -> Judgement {
    let t = plot.time_ns;
    let near =
        |s: &Seen| s.radar != radar && s.radar != u16::MAX && s.time_ns.abs_diff(t) <= PAIR_NS;
    let two = held.seen.iter().any(near);
    let first_result = !held.any_result;
    let first_two_radars = two && !held.two_radars;
    held.any_result = true;
    held.two_radars |= two;
    let d = displacement(held, plot, r);
    let new = Seen {
        radar,
        time_ns: t,
        outside: !r.inside(),
        east: d.0,
        north: d.1,
        cov: d.2,
    };
    let mut verdict = Verdict::Inside;
    if new.outside {
        // One displaced position must explain every radar that has a result within the window, the
        // ones that found the report inside their bound as much as the ones that did not: a second
        // radar that agrees is not enough while a third says otherwise.
        let others = || held.seen.iter().filter(|s| near(s));
        let agreeing_outside =
            others().any(|s| s.outside && displacements_agree(d, s, r.position_sigma_m));
        let conflicting = others().any(|s| !displacements_agree(d, s, r.position_sigma_m));
        verdict = if agreeing_outside && !conflicting {
            Verdict::ConfirmedByRadars
        } else if registered {
            Verdict::ConfirmedByRegistration
        } else if others().any(|s| s.outside) {
            Verdict::RadarsInconsistent
        } else {
            Verdict::UnconfirmedSingleRadar
        };
    }
    // The slot of this radar, else an empty one, else the oldest.
    let slot = held
        .seen
        .iter()
        .position(|s| s.radar == radar)
        .or_else(|| held.seen.iter().position(|s| s.radar == u16::MAX))
        .or_else(|| {
            held.seen
                .iter()
                .enumerate()
                .min_by_key(|(i, s)| (s.time_ns, *i))
                .map(|(i, _)| i)
        });
    if let Some(slot) = slot.and_then(|i| held.seen.get_mut(i)) {
        *slot = new;
    }
    Judgement {
        verdict,
        first_result,
        first_two_radars,
    }
}

impl AdsbCheck {
    /// A check over the fusion's `sites` (indexed by the fusion's source ordinal), with its tables
    /// reserved.
    pub fn new(sites: Vec<RadarSite>) -> Self {
        let bias = vec![None; sites.len()];
        let clocks = vec![Clock::default(); sites.len()];
        let ahead = Vec::with_capacity(sites.len());
        Self {
            sites,
            table: Box::new(CheckTable::new()),
            held: Vec::with_capacity(TABLE_SIZE),
            bias,
            clocks,
            clocks_since_ns: None,
            alike: None,
            ahead,
            by_lat: Vec::with_capacity(TABLE_SIZE),
            by_lat_made: false,
            flagged: Vec::with_capacity(TABLE_SIZE),
            grid: Interference::new(),
            counts: CheckCounts::ZERO,
            now_ns: 0,
        }
    }

    /// Bytes reserved, from the capacities and the verdict table's size.
    pub fn reserved_bytes(&self) -> usize {
        core::mem::size_of::<CheckTable<TABLE_SIZE>>()
            + self.held.capacity() * core::mem::size_of::<Held>()
            + self.flagged.capacity() * core::mem::size_of::<u32>()
            + self.sites.capacity() * core::mem::size_of::<RadarSite>()
            + self.bias.capacity() * core::mem::size_of::<Option<SiteBias>>()
            + self.clocks.capacity() * core::mem::size_of::<Clock>()
            + self.ahead.capacity() * core::mem::size_of::<f64>()
            + self.by_lat.capacity() * core::mem::size_of::<(i32, u32)>()
            + self.grid.reserved_bytes()
    }

    /// Takes the fusion's events, oldest first, then `lost` more that did not fit its table.
    /// `taken` gives the time of the newest plot of a radar that an aircraft's own track took.
    pub fn feed(
        &mut self,
        events: &[CheckEvent],
        lost: u64,
        taken: &dyn Fn(u32, usize) -> Option<i64>,
    ) {
        for event in events {
            match event {
                CheckEvent::Adsb(m) => self.adsb(m),
                CheckEvent::Plot {
                    key, radar, plot, ..
                } => self.plot(*key, usize::from(*radar), plot),
                CheckEvent::Lone { radar, plot } => {
                    self.lone_plot(usize::from(*radar), plot, taken);
                }
            }
        }
        self.counts.events_lost = lost;
    }

    fn adsb(&mut self, m: &Measurement) {
        self.counts.reports_seen = self.counts.reports_seen.saturating_add(1);
        let Some(report) = report_of(m) else {
            self.counts.reports_not_held = self.counts.reports_not_held.saturating_add(1);
            return;
        };
        let low_quality = m.flags & M_LOW_QUALITY != 0;
        let held = Held {
            report,
            lat_e7: m.lat_e7,
            lon_e7: m.lon_e7,
            used: false,
            low_quality,
            seen: [NO_SEEN; SEEN],
            any_result: false,
            two_radars: false,
        };
        match self
            .held
            .binary_search_by_key(&m.addr, |h| h.report.address)
        {
            Ok(i) => {
                let Some(slot) = self.held.get_mut(i) else {
                    return;
                };
                // A report that arrives after a newer one of the aircraft does not replace it.
                if report.time_ns < slot.report.time_ns {
                    return;
                }
                // What the radars said of the aircraft outlives the report.
                let held = Held {
                    seen: slot.seen,
                    any_result: slot.any_result,
                    two_radars: slot.two_radars,
                    ..held
                };
                let was = core::mem::replace(slot, held);
                self.leave(was);
                let fresh = report.time_ns.saturating_sub(was.report.time_ns);
                if !was.low_quality
                    && low_quality
                    && report.time_ns >= was.report.time_ns
                    && fresh <= HOLD_NS as u64
                {
                    self.counts.integrity_drops = self.counts.integrity_drops.saturating_add(1);
                    self.grid
                        .note(AreaKind::Integrity, m.addr, (m.lat_e7, m.lon_e7), m.toa_ns);
                }
            }
            Err(at) if self.held.len() < TABLE_SIZE => self.held.insert(at, held),
            Err(_) => {
                self.counts.reports_not_held = self.counts.reports_not_held.saturating_add(1);
            }
        }
        self.counts.reports_held = self.held.len() as u64;
    }

    /// Counts a report that has left the table.
    fn leave(&mut self, was: Held) {
        let c = &mut self.counts;
        if was.used {
            c.reports_compared = c.reports_compared.saturating_add(1);
        } else {
            c.reports_no_plot_in_window = c.reports_no_plot_in_window.saturating_add(1);
        }
    }

    fn plot(&mut self, key: u32, radar: usize, p: &RadarPlot) {
        self.counts.plots_seen = self.counts.plots_seen.saturating_add(1);
        let bias = self.bias.get(radar).copied().flatten();
        let plot = self
            .sites
            .get(radar)
            .and_then(|site| plot_of(site, p, bias.as_ref()));
        let Some(plot) = plot else {
            self.counts.not_comparable = self.counts.not_comparable.saturating_add(1);
            return;
        };
        let Ok(at) = self.held.binary_search_by_key(&key, |h| h.report.address) else {
            self.counts.no_report_in_window = self.counts.no_report_in_window.saturating_add(1);
            return;
        };
        let Some(held) = self.held.get_mut(at) else {
            return;
        };
        let report = held.report;
        let radar_id = u16::try_from(radar).unwrap_or(u16::MAX - 1);
        let observed = self.table.compare(&report, &plot, &CONFIG);
        match observed {
            Ok(result) => {
                held.used = true;
                if let (Some(clock), Some(axes)) =
                    (self.clocks.get_mut(radar), clock_axes(held, &plot, &result))
                {
                    clock.now().add(axes);
                }
                let j = judge(held, radar_id, &plot, &result, bias.is_some());
                let held = *held;
                self.count_judgement(&j);
                let Some(outside) = j.verdict.recorded() else {
                    return;
                };
                match self.table.record(key, plot.time_ns, outside, &CONFIG) {
                    Ok(()) => {
                        self.counts.checked = self.counts.checked.saturating_add(1);
                        self.after_result(key, &held, plot.time_ns, outside);
                    }
                    Err(_) => self.counts.refused = self.counts.refused.saturating_add(1),
                }
            }
            Err(reason @ (Refusal::AgeTooLarge | Refusal::StationaryAgeTooLarge)) => {
                if reason == Refusal::AgeTooLarge {
                    let held = *held;
                    self.compare_for_clock(radar, &held, &plot);
                }
                self.counts.no_report_in_window = self.counts.no_report_in_window.saturating_add(1);
            }
            Err(_) => self.counts.refused = self.counts.refused.saturating_add(1),
        }
    }

    /// Adds to the radar's clock a plot the check itself leaves out: its report is carried further.
    fn compare_for_clock(&mut self, radar: usize, held: &Held, plot: &Plot) {
        let axes = oa_adsb_check::residual(&held.report, plot, &CLOCK_CONFIG)
            .ok()
            .and_then(|result| clock_axes(held, plot, &result));
        if let (Some(clock), Some(axes)) = (self.clocks.get_mut(radar), axes) {
            clock.now().add(axes);
        }
    }

    /// Adds a plot of a radar-only track to the radar's clock when it can only be of one aircraft that
    /// reports: then the track is a second one of that aircraft. The plot is no evidence about the report,
    /// so nothing else is counted.
    fn lone_plot(
        &mut self,
        radar: usize,
        p: &RadarPlot,
        taken: &dyn Fn(u32, usize) -> Option<i64>,
    ) {
        let Some(site) = self.sites.get(radar).copied() else {
            return;
        };
        let bias = self.bias.get(radar).copied().flatten();
        let Some(plot) = plot_of(&site, p, bias.as_ref()) else {
            return;
        };
        let Some(held) = self.only_aircraft_at(&site, p) else {
            return;
        };
        // An aircraft whose own track the radar's plots go to has no second one: the plot is another's.
        let own = taken(held.report.address, radar)
            .is_some_and(|t| t.abs_diff(p.time_ns) < site.period_ns.unsigned_abs() * 3 / 2);
        if !own {
            self.compare_for_clock(radar, &held, &plot);
        }
    }

    /// The one aircraft of the table that can be the one of the plot `p` of the radar at `site`, by place
    /// and height; `None` when there is none or more than one.
    fn only_aircraft_at(&mut self, site: &RadarSite, p: &RadarPlot) -> Option<Held> {
        if p.alt_ft == NONE_ALT {
            return None;
        }
        let at = plot_convert(&radar_geom(site), site, p, &NO_BIAS, None, NO_ADDR).ok()?;
        let (lat, lon) = (at.m.lat_e7, at.m.lon_e7);
        if !self.by_lat_made {
            self.by_lat.clear();
            let held = self.held.iter();
            self.by_lat
                .extend(held.map(|h| (h.lat_e7, h.report.address)));
            self.by_lat.sort_unstable();
            self.by_lat_made = true;
        }
        // The list is as old as the frame's first such plot, and a report as old as the plot may be: both
        // together are less than as far again.
        let band = (2.0 * LONE_REACH_M * E7_PER_M) as i32;
        let from = self
            .by_lat
            .partition_point(|&(l, _)| l < lat.saturating_sub(band));
        let near = self.by_lat.get(from..).unwrap_or(&[]).iter();
        let mut found = None;
        for &(_, address) in near.take_while(|&&(l, _)| l <= lat.saturating_add(band)) {
            let held = self
                .held
                .binary_search_by_key(&address, |h| h.report.address)
                .ok()
                .and_then(|i| self.held.get(i));
            let Some(held) = held.filter(|h| can_be_at(h, (lat, lon), p)) else {
                continue;
            };
            if found.replace(*held).is_some() {
                return None;
            }
        }
        found
    }

    /// Counts what the judge said and the aircraft's coverage.
    fn count_judgement(&mut self, j: &Judgement) {
        let c = &mut self.counts;
        let field = match j.verdict {
            Verdict::Inside => None,
            Verdict::ConfirmedByRadars => Some(&mut c.confirmed_by_radars),
            Verdict::ConfirmedByRegistration => Some(&mut c.confirmed_by_registration),
            Verdict::UnconfirmedSingleRadar => Some(&mut c.unconfirmed_single_radar),
            Verdict::RadarsInconsistent => Some(&mut c.radars_inconsistent),
        };
        if let Some(n) = field {
            *n = n.saturating_add(1);
        }
        if j.first_result {
            c.aircraft_with_results = c.aircraft_with_results.saturating_add(1);
        }
        if j.first_two_radars {
            c.aircraft_with_two_radars = c.aircraft_with_two_radars.saturating_add(1);
        }
    }

    /// Keeps the list of flagged aircraft and the grid in step with a result.
    fn after_result(&mut self, key: u32, held: &Held, time_ns: u64, outside: bool) {
        if outside {
            self.counts.checked_outside = self.counts.checked_outside.saturating_add(1);
        }
        let state = self.table.state(key, time_ns, &CONFIG);
        let suspect = matches!(state, Some(State::Suspect | State::StaleSuspect));
        match (self.flagged.binary_search(&key), suspect) {
            (Err(i), true) if self.flagged.len() < TABLE_SIZE => {
                self.flagged.insert(i, key);
                self.counts.suspects_begun = self.counts.suspects_begun.saturating_add(1);
            }
            (Ok(i), false) => {
                self.flagged.remove(i);
            }
            _ => {}
        }
        if outside && suspect {
            self.grid.note(
                AreaKind::Disagreement,
                key,
                (held.lat_e7, held.lon_e7),
                i64::try_from(time_ns).unwrap_or(i64::MAX),
            );
        }
    }

    /// Sets what is known of radar `radar`'s registration for the plots fed next: `None` for a radar
    /// whose registration is not established (see [`site_bias`]).
    pub fn set_registration(&mut self, radar: usize, bias: Option<SiteBias>) {
        if let Some(slot) = self.bias.get_mut(radar) {
            *slot = bias;
        }
    }

    /// Moves the check to the frame at `now_ns`: reports older than [`HOLD_NS`] leave the table,
    /// a flagged aircraft the verdict table no longer calls suspect is unflagged, and the grid
    /// moves on.
    pub fn advance(&mut self, now_ns: i64) {
        self.now_ns = now_ns;
        let mut compared = 0u64;
        let mut no_plot = 0u64;
        self.held.retain(|h| {
            let old = now_ns.saturating_sub(i64::try_from(h.report.time_ns).unwrap_or(i64::MAX))
                > HOLD_NS;
            if old {
                if h.used {
                    compared += 1;
                } else {
                    no_plot += 1;
                }
            }
            !old
        });
        let c = &mut self.counts;
        c.reports_compared = c.reports_compared.saturating_add(compared);
        c.reports_no_plot_in_window = c.reports_no_plot_in_window.saturating_add(no_plot);
        c.reports_held = self.held.len() as u64;
        if let Some(now) = to_u64(now_ns) {
            let table = &self.table;
            self.flagged.retain(|&a| {
                matches!(
                    table.state(a, now, &CONFIG),
                    Some(State::Suspect | State::StaleSuspect)
                )
            });
        }
        self.grid.advance(now_ns);
        self.by_lat_made = false;
        let since = *self.clocks_since_ns.get_or_insert(now_ns);
        if now_ns.saturating_sub(since) >= CLOCK_SPAN_NS {
            self.clocks_since_ns = Some(now_ns);
            self.clocks.iter_mut().for_each(Clock::turn);
            self.alike = ahead_alike(&self.clocks, &mut self.ahead);
        }
    }

    /// What the positions say of radar `radar`'s clock. Of one of [`CLOCK_ALIKE_MIN`] radars or more that
    /// are ahead alike, nothing: the reports' times explain it ([`Self::adsb_is_late`]). Fewer can as well
    /// be slow by one cause, so they are named beside the reports.
    pub fn clock_says(&self, radar: usize) -> ClockSays {
        let Some(clock) = self.clocks.get(radar) else {
            return ClockSays::CannotTell;
        };
        let alike = self.alike.is_some_and(|(ahead, radars)| {
            radars >= CLOCK_ALIKE_MIN && (clock.ahead_s - ahead).abs() <= CLOCK_ALIKE_S
        });
        if clock.says == ClockSays::Slow && alike {
            ClockSays::CannotTell
        } else {
            clock.says
        }
    }

    /// Whether most radars' plots are ahead of the ADS-B reports by the same time: the reports then state
    /// times later than their positions.
    pub fn adsb_is_late(&self) -> bool {
        self.alike.is_some()
    }

    /// Whether `address` carries the doubt mark.
    pub fn is_doubtful(&self, address: u32) -> bool {
        self.flagged.binary_search(&address).is_ok()
    }

    /// The addresses that carry the mark, ascending.
    pub fn flagged(&self) -> &[u32] {
        &self.flagged
    }

    /// What the check publishes now.
    pub fn frame(&self) -> AdsbCheckFrame {
        let now = to_u64(self.now_ns).unwrap_or(0);
        let stale = self
            .flagged
            .iter()
            .filter(|&&a| self.table.state(a, now, &CONFIG) == Some(State::StaleSuspect))
            .count();
        AdsbCheckFrame {
            counts: self.counts,
            library: *self.table.counts(),
            suspects: u32::try_from(self.flagged.len().saturating_sub(stale)).unwrap_or(u32::MAX),
            stale_suspects: u32::try_from(stale).unwrap_or(u32::MAX),
            doubt: self.flagged.clone(),
            areas: self.grid.areas().to_vec(),
            areas_unlisted: self.grid.unlisted(),
            grid: self.grid.counts(),
        }
    }

    /// The two reserved tables, for the start-time memory check.
    pub(crate) fn tables_mut(&mut self) -> (&mut Vec<Held>, &mut Vec<u32>) {
        (&mut self.held, &mut self.flagged)
    }

    /// The areas now.
    pub fn areas(&self) -> &[Area] {
        self.grid.areas()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::radar_fusion::{session_site, SIGMA_AZ_DEG, SIGMA_RANGE_M};
    use oa_track::radar::{polar_of, radar_geom, NONE_CODE};
    use oa_track::{M_CORROBORATED, NO_IDENT};

    const S: i64 = 1_000_000_000;
    const FT: f64 = 0.3048;
    const ALT_FT: i32 = 20_000;

    /// Three radars about the aircraft: south-west, east and north-west of 41.3 N, 87.0 W.
    const SITES: [(f64, f64); 3] = [(41.0, -87.0), (41.3, -86.4), (41.7, -87.5)];

    impl AdsbCheck {
        /// [`Self::feed`] where no radar's plots go to an aircraft's own track.
        fn feed_alone(&mut self, events: &[CheckEvent], lost: u64) {
            self.feed(events, lost, &|_, _| None);
        }
    }

    fn site() -> RadarSite {
        site_n(0)
    }

    fn site_n(i: usize) -> RadarSite {
        session_site(&RadarSite {
            lat_deg: SITES[i].0,
            lon_deg: SITES[i].1,
            height_m: 200.0,
            sigma_range_m: 1.0,
            sigma_az_deg: 1.0,
            range_quantum_m: 0.0,
            alt_quantum_ft: 1,
            period_ns: 5 * S,
            epoch_ns: 0,
            sensor: 0,
        })
    }

    fn check() -> AdsbCheck {
        AdsbCheck::new((0..3).map(site_n).collect())
    }

    /// An aircraft `north_deg` degrees north of the radar's latitude, at 20,000 ft, with a
    /// velocity of zero and a 9 m sigma (NACp 9 and better), reporting at `t_ns`.
    fn report(addr: u32, t_ns: i64, north_deg: f64) -> Measurement {
        Measurement {
            toa_ns: t_ns,
            pos_cov_m2: [81.0, 0.0, 81.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            lat_e7: ((41.0 + north_deg) * 1.0e7) as i32,
            lon_e7: -870_000_000,
            alt_ft: ALT_FT,
            vrate_fpm: 0,
            addr,
            alt_quant_ft: 25,
            sensor: 1,
            ident: NO_IDENT,
            flags: M_HAS_VEL | M_CORROBORATED,
            category: 0,
            vel_lag_s: 0.0,
        }
    }

    /// The plot of the point the report of `north_deg` names, `error_deg` of latitude further north,
    /// seen by radar 0.
    fn plot(t_ns: i64, north_deg: f64, error_deg: f64) -> RadarPlot {
        plot_with(0, t_ns, north_deg, error_deg, (0.0, 0.0))
    }

    /// The same as radar `radar` measures it, with that radar's own range (metres) and azimuth
    /// (degrees) bias added.
    fn plot_with(
        radar: usize,
        t_ns: i64,
        north_deg: f64,
        error_deg: f64,
        (range_bias_m, az_bias_deg): (f64, f64),
    ) -> RadarPlot {
        let g = radar_geom(&site_n(radar));
        let (range_m, az_deg) = polar_of(
            &g,
            41.0 + north_deg + error_deg,
            -87.0,
            f64::from(ALT_FT) * FT,
        );
        RadarPlot {
            time_ns: t_ns,
            range_m: range_m + range_bias_m,
            az_deg: az_deg + az_bias_deg,
            alt_ft: ALT_FT,
            addr: 0,
            label: 0,
            mode_a: NONE_CODE,
            primary_only: false,
        }
    }

    fn adsb(m: Measurement) -> CheckEvent {
        CheckEvent::Adsb(m)
    }

    fn assigned(key: u32, p: RadarPlot) -> CheckEvent {
        assigned_at(0, key, p)
    }

    fn assigned_at(radar: u16, key: u32, p: RadarPlot) -> CheckEvent {
        CheckEvent::Plot {
            key,
            radar,
            how: 0,
            plot: p,
        }
    }

    /// The report and the plot a second later of an aircraft reported 5 km north of where every
    /// radar sees it, seen at second `k` by radar `k` mod 3.
    fn spoofed(addr: u32, k: i64, at_s: i64) -> [CheckEvent; 2] {
        let t = at_s * S;
        let radar = usize::try_from(k % 3).unwrap();
        [
            adsb(report(addr, t, 0.3)),
            assigned_at(
                u16::try_from(radar).unwrap(),
                addr,
                plot_with(radar, t + S / 2, 0.3, 0.045, (0.0, 0.0)),
            ),
        ]
    }

    /// The identities every run must keep: each plot and each report ends in one counted outcome.
    fn assert_ledger(c: &CheckCounts) {
        assert_eq!(
            c.plots_seen,
            c.checked
                + c.no_report_in_window
                + c.refused
                + c.not_comparable
                + c.unconfirmed_single_radar
                + c.radars_inconsistent,
            "{c:?}"
        );
        assert_eq!(
            c.reports_seen,
            c.reports_compared + c.reports_no_plot_in_window + c.reports_not_held + c.reports_held,
            "{c:?}"
        );
    }

    /// `n` seconds of one aircraft that reports its true place and is seen a second later.
    fn honest(addr: u32, from_s: i64, n: i64, north: f64) -> Vec<CheckEvent> {
        let mut v = Vec::new();
        for k in from_s..from_s + n {
            v.push(adsb(report(addr, k * S, north)));
            v.push(assigned(addr, plot(k * S + S / 2, north, 0.0)));
        }
        v
    }

    // The sigmas the check gives the library are the session profile's sourced ones, taken from
    // the fusion's own site list, and the sites' bias bounds are zero.
    // REQ: OA-REG-105
    #[test]
    fn the_radar_errors_are_the_sourced_session_profile() {
        let s = site();
        assert_eq!(
            (s.sigma_range_m, s.sigma_az_deg),
            (SIGMA_RANGE_M, SIGMA_AZ_DEG)
        );
        assert_eq!((SIGMA_RANGE_M, SIGMA_AZ_DEG), (70.0, 0.08));
        let p = plot_of(&s, &plot(S, 0.3, 0.0), None).unwrap();
        assert_eq!(p.range_sigma_m, 70.0);
        assert_eq!(p.azimuth_sigma_rad, 0.08_f64.to_radians());
        assert_eq!((p.range_bias_bound_m, p.azimuth_bias_bound_rad), (0.0, 0.0));
        assert_eq!(p.site_height_m, 200.0);
    }

    // REQ: OA-REG-098
    #[test]
    fn a_report_older_than_the_one_held_does_not_replace_it() {
        let mut c = check();
        c.feed_alone(
            &[adsb(report(5, 10 * S, 0.1)), adsb(report(5, 9 * S, 0.1))],
            0,
        );
        assert_eq!(c.counts.reports_seen, 2);
        assert_eq!(c.counts.reports_held, 1);
        assert_eq!(
            c.counts.reports_no_plot_in_window, 0,
            "the newer report stands"
        );
        c.feed_alone(&[adsb(report(5, 11 * S, 0.1))], 0);
        assert_eq!(c.counts.reports_no_plot_in_window, 1);
    }

    // The radius is the sigma times 2.4477; the unknown-accuracy sigma and a negative time give none.
    // REQ: OA-REG-105
    #[test]
    fn a_report_gets_its_radius_from_its_sigma_and_never_from_a_default() {
        let r = report_of(&report(5, S, 0.3)).unwrap();
        assert!((r.radius_95_m.unwrap() - 9.0 * RADIUS_95_PER_SIGMA).abs() < 1e-9);
        assert_eq!(r.address, 5);
        assert_eq!(r.altitude_ft, Some(20_000.0));
        assert_eq!(
            r.velocity.map(|v| (v.east_mps, v.north_mps)),
            Some((0.0, 0.0))
        );
        let mut unknown = report(5, S, 0.3);
        unknown.pos_cov_m2 = [(378.307_f64 * 378.307_f64) as f32, 0.0, 0.0];
        assert_eq!(report_of(&unknown).unwrap().radius_95_m, None);
        let mut near = report(5, S, 0.3);
        near.pos_cov_m2 = [(378.33_f64 * 378.33_f64) as f32, 0.0, 0.0];
        assert!(report_of(&near).unwrap().radius_95_m.is_some());
        assert!(report_of(&report(5, -1, 0.3)).is_none());
        let mut no_alt = report(5, S, 0.3);
        no_alt.alt_ft = NONE_I32;
        no_alt.flags = 0;
        let r = report_of(&no_alt).unwrap();
        assert_eq!((r.altitude_ft, r.velocity), (None, None));
    }

    // An honest aircraft is checked each time and never flagged.
    // REQ: OA-REG-105
    #[test]
    fn an_honest_aircraft_is_checked_and_not_flagged() {
        let mut c = check();
        c.feed_alone(&honest(7, 1, 20, 0.3), 0);
        c.advance(25 * S);
        let f = c.frame();
        assert_eq!(f.counts.plots_seen, 20);
        assert_eq!(f.counts.checked, 20);
        assert_eq!(f.counts.checked_outside, 0);
        assert_eq!((f.suspects, f.stale_suspects), (0, 0));
        assert!(f.doubt.is_empty() && !c.is_doubtful(7));
        assert_ledger(&f.counts);
    }

    // A position 5 km from the plots is outside every time; the fourth makes it suspect, and not
    // before. The mark is the engine's: `is_doubtful`.
    // REQ: OA-REG-105
    #[test]
    fn four_results_outside_make_an_aircraft_suspect_and_not_three() {
        let mut c = check();
        for k in 1..=5 {
            c.feed_alone(&spoofed(9, k, k), 0);
            // The first result has no second radar to confirm it and counts for nothing.
            assert_eq!(c.is_doubtful(9), k == 5, "after {k}");
        }
        let f = c.frame();
        assert_eq!((f.counts.checked, f.counts.checked_outside), (4, 4));
        assert_eq!(f.counts.unconfirmed_single_radar, 1);
        assert_eq!(f.counts.confirmed_by_radars, 4);
        assert_eq!((f.suspects, f.counts.suspects_begun), (1, 1));
        assert_eq!(f.doubt, vec![9]);
        assert_ledger(&f.counts);
    }

    // A suspect that loses radar is shown as a stale suspect, and only new results clear it.
    // REQ: OA-REG-105
    #[test]
    fn a_suspect_stays_through_silence_and_new_results_clear_it() {
        let mut c = check();
        for k in 1..=5 {
            c.feed_alone(&spoofed(9, k, k), 0);
        }
        c.advance(100 * S);
        let f = c.frame();
        assert_eq!((f.suspects, f.stale_suspects), (0, 1));
        assert!(c.is_doubtful(9), "time never clears it");
        // Five plots that agree leave three failures in the window of eight.
        for k in 0..5 {
            let t = (200 + k) * S;
            c.feed_alone(
                &[
                    adsb(report(9, t, 0.3)),
                    assigned(9, plot(t + S / 2, 0.3, 0.0)),
                ],
                0,
            );
        }
        assert!(!c.is_doubtful(9));
        assert_eq!(c.frame().doubt, Vec::<u32>::new());
    }

    // A plot with no report held, or none within 3 s, is counted as such and nothing else.
    // REQ: OA-REG-105
    #[test]
    fn a_plot_with_no_report_in_the_window_is_counted_so() {
        let mut c = check();
        c.feed_alone(&[assigned(3, plot(S, 0.3, 0.0))], 0);
        c.feed_alone(
            &[
                adsb(report(3, 10 * S, 0.3)),
                assigned(3, plot(13 * S + 1, 0.3, 0.0)),
            ],
            0,
        );
        c.feed_alone(&[assigned(3, plot(13 * S, 0.3, 0.0))], 0);
        let f = c.frame();
        assert_eq!(f.counts.no_report_in_window, 2, "{:?}", f.counts);
        assert_eq!(
            f.counts.checked, 1,
            "the plot 3 s after is inside the limit"
        );
        assert_eq!(f.library.count(Refusal::AgeTooLarge), 1);
        assert_ledger(&f.counts);
    }

    // A refusal other than age is counted under the library's own reason.
    // REQ: OA-REG-105
    #[test]
    fn another_refusal_is_counted_by_its_reason() {
        let mut c = check();
        let mut m = report(4, S, 0.3);
        m.alt_ft = NONE_I32;
        let mut p = plot(S + S / 2, 0.3, 0.0);
        p.alt_ft = NONE_ALT;
        let mut unknown = report(6, S, 0.3);
        unknown.pos_cov_m2 = [(378.307_f64 * 378.307_f64) as f32, 0.0, 0.0];
        c.feed_alone(
            &[
                adsb(m),
                assigned(4, p),
                adsb(unknown),
                assigned(6, plot(S + S / 2, 0.3, 0.0)),
            ],
            0,
        );
        let f = c.frame();
        assert_eq!(f.counts.refused, 2);
        assert_eq!(f.library.count(Refusal::NoHeight), 1);
        assert_eq!(f.library.count(Refusal::RadiusMissing), 1);
        assert_eq!(f.counts.checked, 0);
        assert_ledger(&f.counts);
    }

    // A plot from a radar the list does not have, or at a negative time, is not comparable.
    // REQ: OA-REG-105
    #[test]
    fn a_plot_that_cannot_be_placed_is_counted_apart() {
        let mut c = check();
        let mut late = plot(S, 0.3, 0.0);
        late.time_ns = -1;
        c.feed_alone(
            &[
                adsb(report(2, S, 0.3)),
                CheckEvent::Plot {
                    key: 2,
                    radar: 5,
                    how: 0,
                    plot: plot(S, 0.3, 0.0),
                },
                assigned(2, late),
            ],
            0,
        );
        assert_eq!(c.frame().counts.not_comparable, 2);
        assert_ledger(&c.frame().counts);
    }

    // A report leaves the table compared or unmatched, and the table holds only the newest of each
    // aircraft; one past a minute is dropped by the frame.
    // REQ: OA-REG-105
    #[test]
    fn a_report_ends_compared_or_with_no_plot_in_the_window() {
        let mut c = check();
        c.feed_alone(
            &[
                adsb(report(1, S, 0.3)),
                adsb(report(1, 2 * S, 0.3)),
                assigned(1, plot(2 * S + S / 2, 0.3, 0.0)),
                adsb(report(2, S, 0.3)),
            ],
            0,
        );
        let f = c.frame().counts;
        assert_eq!((f.reports_seen, f.reports_held), (3, 2));
        assert_eq!((f.reports_no_plot_in_window, f.reports_compared), (1, 0));
        assert_ledger(&f);
        c.advance(63 * S);
        let f = c.frame().counts;
        assert_eq!(
            (
                f.reports_held,
                f.reports_no_plot_in_window,
                f.reports_compared
            ),
            (0, 2, 1)
        );
        assert_ledger(&f);
        // At exactly 60 s it is still held.
        let mut c = check();
        c.feed_alone(&[adsb(report(1, S, 0.3))], 0);
        c.advance(61 * S);
        assert_eq!(c.frame().counts.reports_held, 1);
        c.advance(61 * S + 1);
        assert_eq!(c.frame().counts.reports_held, 0);
    }

    // The table of reports holds the library's measured size; the next aircraft is counted.
    // REQ: OA-REG-105
    #[test]
    fn a_full_table_of_reports_counts_the_aircraft_it_cannot_hold() {
        let mut c = check();
        let events: Vec<CheckEvent> = (0..TABLE_SIZE as u32 + 3)
            .map(|a| adsb(report(a + 1, S, 0.3)))
            .collect();
        c.feed_alone(&events, 0);
        let f = c.frame().counts;
        assert_eq!((f.reports_held, f.reports_not_held), (TABLE_SIZE as u64, 3));
        assert_ledger(&f);
    }

    // Integrity falling to the bar, after a report that met it within a minute, is a drop; three
    // aircraft near one place make an area of that kind.
    // REQ: OA-REG-107
    #[test]
    fn integrity_drops_make_an_area_when_three_aircraft_lose_it_together() {
        let mut c = check();
        for a in 1..=3u32 {
            c.feed_alone(&[adsb(report(a, 10 * S, 0.3))], 0);
            let mut low = report(a, 12 * S, 0.3);
            low.flags |= M_LOW_QUALITY;
            c.feed_alone(&[adsb(low)], 0);
        }
        c.advance(13 * S);
        let f = c.frame();
        assert_eq!(f.counts.integrity_drops, 3);
        assert_eq!(f.areas.len(), 1);
        assert_eq!(
            (f.areas[0].kind, f.areas[0].aircraft),
            (AreaKind::Integrity, 3)
        );
        // A report that was already low, or follows a gap of over a minute, is no drop.
        let mut c = check();
        let mut low = report(1, 10 * S, 0.3);
        low.flags |= M_LOW_QUALITY;
        c.feed_alone(&[adsb(low)], 0);
        c.feed_alone(&[adsb(low)], 0);
        c.feed_alone(&[adsb(report(2, 10 * S, 0.3))], 0);
        let mut late = report(2, 71 * S, 0.3);
        late.flags |= M_LOW_QUALITY;
        c.feed_alone(&[adsb(late)], 0);
        assert_eq!(c.frame().counts.integrity_drops, 0);
    }

    // Three aircraft near one place that are each made suspect make a disagreement area; one
    // elsewhere does not join it.
    // REQ: OA-REG-107
    #[test]
    fn three_suspects_near_one_place_make_a_disagreement_area() {
        let mut c = check();
        for a in 1..=3u32 {
            for k in 1..=5i64 {
                c.feed_alone(&spoofed(a, k, 20 * i64::from(a) + k), 0);
            }
        }
        c.advance(100 * S);
        let f = c.frame();
        assert_eq!(f.suspects + f.stale_suspects, 3);
        assert_eq!(f.areas.len(), 1, "{:?}", f.areas);
        assert_eq!(f.areas[0].kind, AreaKind::Disagreement);
        assert!(f.areas[0].aircraft >= 3);
        assert_eq!(f.grid.begun, 1);
    }

    // The same events give the same frame, and a run is its inputs alone.
    // REQ: OA-REG-105
    #[test]
    fn the_same_events_give_the_same_frame() {
        let run = || {
            let mut c = check();
            let mut ev = honest(7, 1, 10, 0.3);
            for k in 1..=5i64 {
                ev.push(adsb(report(9, k * S, 0.3)));
                ev.push(assigned(9, plot(k * S + S / 2, 0.3, 0.045)));
            }
            c.feed_alone(&ev, 2);
            c.advance(30 * S);
            c.frame()
        };
        assert_eq!(run(), run());
        assert_eq!(run().counts.events_lost, 2);
    }

    // A table reserved at start does not grow with the traffic.
    // REQ: OA-REG-105
    #[test]
    fn the_tables_are_reserved_at_start_and_do_not_grow() {
        let mut c = check();
        let before = (c.held.capacity(), c.flagged.capacity(), c.reserved_bytes());
        let events: Vec<CheckEvent> = (0..TABLE_SIZE as u32)
            .flat_map(|a| honest(a + 1, 1, 2, 0.3))
            .collect();
        c.feed_alone(&events, 0);
        assert_eq!(
            (c.held.capacity(), c.flagged.capacity(), c.reserved_bytes()),
            before
        );
        assert!(before.2 > TABLE_SIZE * core::mem::size_of::<Held>());
    }

    /// The events of one second for aircraft `addr` at its true place, seen by radar `radar` with
    /// that radar's own bias.
    fn biased(addr: u32, radar: usize, at_s: i64, bias: (f64, f64)) -> [CheckEvent; 2] {
        let t = at_s * S;
        [
            adsb(report(addr, t, 0.3)),
            assigned_at(
                u16::try_from(radar).unwrap(),
                addr,
                plot_with(radar, t + S / 2, 0.3, 0.0, bias),
            ),
        ]
    }

    // A position displaced the same way against three radars is a suspect once four results are
    // confirmed; the first, with no second radar, is counted and is nothing else.
    // REQ: OA-REG-105
    #[test]
    fn a_spoof_displaced_against_three_radars_is_a_suspect() {
        let mut c = check();
        for k in 1..=8 {
            c.feed_alone(&spoofed(5, k, k), 0);
        }
        let f = c.frame();
        assert!(c.is_doubtful(5), "{:?}", f.counts);
        assert_eq!(f.counts.confirmed_by_radars, 7);
        assert_eq!(f.counts.unconfirmed_single_radar, 1);
        assert_eq!(f.counts.radars_inconsistent, 0);
        assert_eq!(f.counts.aircraft_with_results, 1);
        assert_eq!(f.counts.aircraft_with_two_radars, 1);
        assert_ledger(&f.counts);
    }

    // One radar with an azimuth offset, the others seeing the aircraft where it reports itself, is
    // never a suspect: its results are counted as unconfirmed and recorded as nothing.
    // REQ: OA-REG-105
    #[test]
    fn a_single_biased_radar_is_not_a_suspect() {
        let mut c = check();
        for k in 1..=20 {
            c.feed_alone(&biased(5, 0, 2 * k, (0.0, 0.5)), 0);
            c.feed_alone(&biased(5, 1, 2 * k + 1, (0.0, 0.0)), 0);
        }
        let f = c.frame();
        assert!(!c.is_doubtful(5) && f.doubt.is_empty());
        assert_eq!(f.counts.checked_outside, 0);
        assert_eq!(f.counts.unconfirmed_single_radar, 20, "{:?}", f.counts);
        assert_eq!((f.counts.suspects_begun, f.areas.len()), (0, 0));
        assert_ledger(&f.counts);
        // Alone, with no other radar at all, the same.
        let mut c = check();
        for k in 1..=20 {
            c.feed_alone(&biased(6, 0, k, (0.0, 0.5)), 0);
        }
        assert!(!c.is_doubtful(6));
        assert_eq!(c.frame().counts.unconfirmed_single_radar, 20);
    }

    // Two radars with opposite offsets both disagree, and not with one displacement: not a suspect,
    // counted as inconsistent.
    // REQ: OA-REG-105
    #[test]
    fn two_radars_with_opposite_biases_are_not_a_suspect() {
        let mut c = check();
        for k in 1..=20 {
            c.feed_alone(&biased(5, 0, 2 * k, (0.0, 0.5)), 0);
            c.feed_alone(&biased(5, 1, 2 * k + 1, (0.0, -0.5)), 0);
        }
        let f = c.frame();
        assert!(!c.is_doubtful(5));
        let o = f.counts;
        assert_eq!((o.confirmed_by_radars, o.checked_outside), (0, 0), "{o:?}");
        assert_eq!(o.unconfirmed_single_radar, 1);
        assert_eq!(o.radars_inconsistent, 39);
        assert_ledger(&o);
        // A range offset on one and an azimuth offset on the other disagree too.
        let mut c = check();
        for k in 1..=20 {
            c.feed_alone(&biased(5, 0, 2 * k, (900.0, 0.0)), 0);
            c.feed_alone(&biased(5, 2, 2 * k + 1, (0.0, 0.5)), 0);
        }
        assert!(!c.is_doubtful(5));
    }

    // A radar whose registration is established is believed alone, against the bound that includes
    // the registration's uncertainty; an unestablished one is not.
    // REQ: OA-REG-105
    #[test]
    fn a_registered_single_radar_with_a_displaced_report_is_a_suspect() {
        let registered = SiteBias {
            range_m: 0.0,
            az_deg: 0.0,
            range_sigma_m: 10.0,
            az_sigma_deg: 0.02,
        };
        let mut c = check();
        c.set_registration(0, Some(registered));
        for k in 1..=4 {
            assert!(!c.is_doubtful(8), "before result {k}");
            c.feed_alone(
                &[
                    adsb(report(8, k * S, 0.3)),
                    assigned(8, plot(k * S + S / 2, 0.3, 0.045)),
                ],
                0,
            );
        }
        let f = c.frame();
        assert!(c.is_doubtful(8), "{:?}", f.counts);
        assert_eq!(f.counts.confirmed_by_registration, 4);
        assert_eq!(f.counts.unconfirmed_single_radar, 0);
        assert_ledger(&f.counts);
        // The same displacement from a radar with no registration is not.
        let mut c = check();
        for k in 1..=8 {
            c.feed_alone(
                &[
                    adsb(report(8, k * S, 0.3)),
                    assigned(8, plot(k * S + S / 2, 0.3, 0.045)),
                ],
                0,
            );
        }
        assert!(!c.is_doubtful(8));
    }

    // A registered radar's plots are corrected by its estimate, and its bound holds the estimate's
    // uncertainty: a plot with exactly the registered offset is inside, one beyond it is not.
    // REQ: OA-REG-105
    #[test]
    fn a_registered_radars_plots_are_corrected_and_bounded_by_its_estimate() {
        let b = SiteBias {
            range_m: 30.0,
            az_deg: 0.25,
            range_sigma_m: 10.0,
            az_sigma_deg: 0.02,
        };
        let mut c = check();
        c.set_registration(0, Some(b));
        for k in 1..=6 {
            c.feed_alone(&biased(4, 0, k, (30.0, 0.25)), 0);
        }
        let f = c.frame();
        assert_eq!((f.counts.checked, f.counts.checked_outside), (6, 0));
        // Uncorrected, the same plots are outside.
        let mut c = check();
        c.set_registration(0, None);
        for k in 1..=6 {
            c.feed_alone(&biased(4, 0, k, (30.0, 0.5)), 0);
        }
        assert_eq!(c.frame().counts.checked, 0);
    }

    // A second radar's displacement counts only within 15 s.
    // REQ: OA-REG-105
    #[test]
    fn two_radars_confirm_each_other_only_within_the_pair_window() {
        let mut c = check();
        c.feed_alone(&spoofed(5, 0, 100), 0);
        c.feed_alone(&spoofed(5, 1, 100 + 14), 0);
        assert_eq!(c.frame().counts.confirmed_by_radars, 1);
        let mut c = check();
        c.feed_alone(&spoofed(5, 0, 100), 0);
        c.feed_alone(&spoofed(5, 1, 100 + 16), 0);
        let o = c.frame().counts;
        assert_eq!((o.confirmed_by_radars, o.unconfirmed_single_radar), (0, 2));
        // And the coverage: two radars within the window count once, one radar never does.
        assert_eq!(o.aircraft_with_two_radars, 0);
        let mut c = check();
        for k in 0..3 {
            c.feed_alone(&spoofed(5, k, 100 + k), 0);
        }
        assert_eq!(c.frame().counts.aircraft_with_two_radars, 1);
    }

    // The registration is read by the registration's own rule, and not before it is established.
    // REQ: OA-REG-105
    #[test]
    fn a_registration_is_used_only_when_it_is_established() {
        use oa_track::registration::reg_new;
        let mut r = reg_new();
        assert_eq!(site_bias(&r), None, "a fresh estimate is not established");
        r.used = 1;
        r.range_m = 12.0;
        r.az_deg = 0.1;
        r.var_range_m2 = 100.0;
        r.var_az_deg2 = 0.0004;
        let b = site_bias(&r).unwrap();
        assert_eq!((b.range_m, b.az_deg, b.range_sigma_m), (12.0, 0.1, 10.0));
        assert!((b.az_sigma_deg - 0.02).abs() < 1e-12);
        r.var_range_m2 = 100.1;
        assert_eq!(site_bias(&r), None, "range sigma over 10 m");
        r.var_range_m2 = 100.0;
        r.var_az_deg2 = 0.000_401;
        assert_eq!(site_bias(&r), None, "azimuth sigma over 0.02 degree");
        r.var_az_deg2 = 0.0004;
        r.suspect = true;
        assert_eq!(site_bias(&r), None, "suspect");
        r.suspect = false;
        r.not_converging = true;
        assert_eq!(site_bias(&r), None, "not converging");
    }

    // A third radar that sees the aircraft where it reports itself says the position is not
    // displaced: two radars that agree with each other are not enough against it.
    // REQ: OA-REG-105
    #[test]
    fn a_third_radar_that_agrees_with_the_report_vetoes_two_that_do_not() {
        let mut c = check();
        for k in 1..=12 {
            let t = k * S;
            c.feed_alone(
                &[
                    adsb(report(5, t, 0.3)),
                    assigned_at(0, 5, plot_with(0, t + S / 2, 0.3, 0.045, (0.0, 0.0))),
                    assigned_at(1, 5, plot_with(1, t + S / 2, 0.3, 0.045, (0.0, 0.0))),
                    assigned_at(2, 5, plot_with(2, t + S / 2, 0.3, 0.0, (0.0, 0.0))),
                ],
                0,
            );
        }
        let f = c.frame();
        assert!(!c.is_doubtful(5), "{:?}", f.counts);
        // Before the third radar is heard the first two agree once; after it never.
        assert_eq!(f.counts.checked_outside, 1);
        assert!(f.counts.radars_inconsistent >= 20, "{:?}", f.counts);
        assert_ledger(&f.counts);
    }

    /// Seconds `from` to `to` of `velocities.len()` aircraft, each reporting every second and seen by
    /// radar 0 half a second later, where it is `ahead_s` after the time the plot states, with the
    /// radar's own offsets of range (metres) and azimuth (degrees). Every `stray`th plot is 9 km north of
    /// that. With `lone` the plots are a radar-only track's.
    fn clock_seconds(
        c: &mut AdsbCheck,
        velocities: &[(f64, f64)],
        (ahead_s, lone): (f64, bool),
        (range_m, az_deg): (f64, f64),
        stray: usize,
        seconds: core::ops::RangeInclusive<i64>,
    ) {
        let g = radar_geom(&site());
        let place = |i: usize, t: f64| {
            let (e, n) = velocities[i];
            (
                41.4 + 0.05 * i as f64 + n * t / 111_200.0,
                -87.2 + 0.08 * i as f64 + e * t / 83_900.0,
            )
        };
        let mut plots = 0;
        for second in seconds {
            let mut events = Vec::new();
            for (i, &(e, n)) in velocities.iter().enumerate() {
                let (lat, lon) = place(i, second as f64);
                let mut m = report(1 + i as u32, second * S, 0.0);
                (m.lat_e7, m.lon_e7) = ((lat * 1e7) as i32, (lon * 1e7) as i32);
                (m.vel_east_mps, m.vel_north_mps) = (e as f32, n as f32);
                let (lat, lon) = place(i, second as f64 + 0.5 + ahead_s);
                plots += 1;
                let off = if plots % stray == 0 { 0.08 } else { 0.0 };
                let (range, az) = polar_of(&g, lat + off, lon, f64::from(ALT_FT) * FT);
                let mut p = plot(second * S + S / 2, 0.3, 0.0);
                (p.range_m, p.az_deg) = (range + range_m, az + az_deg);
                events.push(adsb(m));
                events.push(if lone {
                    CheckEvent::Lone { radar: 0, plot: p }
                } else {
                    assigned(1 + i as u32, p)
                });
            }
            c.feed_alone(&events, 0);
            c.advance(second * S);
        }
    }

    /// The first minute of such traffic.
    fn clock_run(
        velocities: &[(f64, f64)],
        ahead_s: f64,
        offsets: (f64, f64),
        stray: usize,
    ) -> AdsbCheck {
        let mut c = check();
        let ahead = (ahead_s, false);
        clock_seconds(&mut c, velocities, ahead, offsets, stray, 0..=29);
        assert_eq!(
            c.clock_says(0),
            ClockSays::CannotTell,
            "judged before its time"
        );
        clock_seconds(&mut c, velocities, ahead, offsets, stray, 30..=60);
        c
    }

    const FOUR_WAYS: [(f64, f64); 4] = [(200.0, 0.0), (-200.0, 0.0), (0.0, 200.0), (0.0, -200.0)];

    // A radar's plots ahead of the reports by a second of flight or more give its clock away; none, or
    // plots behind them (as the recorded long-range radars', by 1.2 to 1.6 s), or offsets of the radar's
    // own, or plots of other aircraft, leave it right; half a second is neither. With nothing more to
    // compare a slow clock stays slow and a right one is believed for five minutes.
    // REQ: OA-REG-098
    #[test]
    fn a_slow_clock_is_told_from_offsets_and_strays() {
        use ClockSays::{CannotTell, Right, Slow};
        for (ahead_s, offsets, stray, want) in [
            (1.0, (0.0, 0.0), usize::MAX, Slow),
            (1.0, (-500.0, -0.5), usize::MAX, Slow),
            (2.4, (500.0, 0.5), usize::MAX, Slow),
            (0.5, (0.0, 0.0), usize::MAX, CannotTell),
            (0.0, (0.0, 0.0), usize::MAX, Right),
            (0.0, (500.0, 0.5), usize::MAX, Right),
            (0.0, (-500.0, -0.5), usize::MAX, Right),
            (-1.6, (0.0, 0.0), usize::MAX, Right),
        ] {
            let mut c = clock_run(&FOUR_WAYS, ahead_s, offsets, stray);
            assert_eq!(c.clock_says(0), want, "{ahead_s} {offsets:?} {stray}");
            assert_eq!((c.clock_says(1), c.clock_says(9)), (CannotTell, CannotTell));
            for k in 1..=20 {
                c.advance((60 + 30 * k) * S);
                let after = if want == Right && k > 10 {
                    CannotTell
                } else {
                    want
                };
                assert_eq!(c.clock_says(0), after, "{ahead_s} {offsets:?}, span {k}");
            }
        }
        let c = clock_run(&FOUR_WAYS, 0.0, (0.0, 0.0), 10);
        assert_ne!(c.clock_says(0), Slow);
        // One aircraft flying straight cannot tell an offset from a clock, and names nothing.
        for (ahead_s, offsets) in [(0.0, (500.0, 0.5)), (0.0, (-500.0, -0.5))] {
            let c = clock_run(&FOUR_WAYS[..1], ahead_s, offsets, usize::MAX);
            assert_ne!(c.clock_says(0), Slow, "{ahead_s} {offsets:?}");
        }
    }

    // Once named, a clock is cleared by plots that lie right and by nothing else: a clock put right is
    // cleared within 90 s, one brought to half a second slow stays named, and one that comes from right to
    // half a second is not named.
    // REQ: OA-REG-098
    #[test]
    fn a_clock_is_cleared_by_plots_that_lie_right_and_by_nothing_else() {
        use ClockSays::{Right, Slow};
        let run = |ahead: [f64; 2], from: i64| {
            let mut c = check();
            let still = (0.0, 0.0);
            let far = usize::MAX;
            clock_seconds(&mut c, &FOUR_WAYS, (ahead[0], false), still, far, 0..=from);
            let before = c.clock_says(0);
            let second = (ahead[1], false);
            clock_seconds(&mut c, &FOUR_WAYS, second, still, far, from + 1..=from + 90);
            (before, c.clock_says(0))
        };
        for from in [60, 70, 89] {
            assert_eq!(run([2.0, 0.0], from), (Slow, Right), "{from}");
            assert_eq!(run([2.0, 0.5], from), (Slow, Slow), "{from}");
            assert_eq!(run([0.0, 0.5], from), (Right, Right), "{from}");
        }
    }

    // Plots of a radar-only track count as those of the one aircraft that can be there: not with two
    // aircraft within reach, not at another height, and not when the radar's plots of that aircraft go to
    // its own track.
    // REQ: OA-REG-098
    #[test]
    fn the_plots_of_a_second_track_show_the_clock_too() {
        let still = (0.0, 0.0);
        let far = usize::MAX;
        let mut c = check();
        clock_seconds(&mut c, &FOUR_WAYS, (2.5, true), still, far, 0..=60);
        assert_eq!(c.clock_says(0), ClockSays::Slow);
        assert_eq!(c.frame().counts.plots_seen, 0);
        let lone = |p: RadarPlot| CheckEvent::Lone { radar: 0, plot: p };
        let count = |events: &[CheckEvent]| {
            let mut c = check();
            c.feed_alone(events, 0);
            c.clocks[0].now().n
        };
        let p = plot(S, 0.3, 0.02);
        assert_eq!(count(&[adsb(report(5, S, 0.3)), lone(p)]), 1);
        assert_eq!(count(&[adsb(report(5, S, 0.4)), lone(p)]), 0);
        let two = [adsb(report(5, S, 0.3)), adsb(report(6, S, 0.31)), lone(p)];
        assert_eq!(count(&two), 0);
        for (feet, want) in [(300, 1), (400, 0)] {
            let high = RadarPlot {
                alt_ft: ALT_FT + feet,
                ..p
            };
            assert_eq!(count(&[adsb(report(5, S, 0.3)), lone(high)]), want);
        }
        let without = RadarPlot {
            alt_ft: NONE_ALT,
            ..p
        };
        assert_eq!(count(&[adsb(report(5, S, 0.3)), lone(without)]), 0);
        // Not when the radar's plots of the aircraft go to its own track, however many other radars see
        // it; one of another radar, or an old one, is no such plot.
        for (radar, t_ns, want) in [(0, S, 0), (0, 6 * S, 0), (0, 9 * S, 1), (1, S, 1)] {
            let mut c = check();
            let events = [adsb(report(5, S, 0.3)), lone(p)];
            c.feed(&events, 0, &|key, of| {
                (key == 5 && of == radar).then_some(t_ns)
            });
            assert_eq!(c.clocks[0].now().n, want, "radar {radar} at {t_ns}");
        }
    }

    // Radars ahead alike: the reports' times are late. Three or more of them are not named; two are, since
    // they can be slow by one cause; and a radar ahead by more than that has a slow clock of its own.
    // REQ: OA-REG-098
    #[test]
    fn radars_ahead_alike_show_late_reports_and_not_slow_clocks() {
        let clock = |says, ahead_s| Clock {
            says,
            ahead_s,
            ..Clock::default()
        };
        let slow = |ahead_s| clock(ClockSays::Slow, ahead_s);
        let right = clock(ClockSays::Right, 0.1);
        let none = Clock::default();
        for (clocks, want) in [
            (vec![slow(1.0), slow(1.3), right], Some((1.3, 2))),
            (vec![slow(1.0), slow(1.3), slow(4.0), none], Some((1.3, 2))),
            (vec![slow(1.0), slow(1.3), right, right], None),
            (vec![slow(1.0), slow(1.6), slow(2.2)], None),
            (vec![slow(1.0), none, none], None),
            (vec![slow(1.0), right], None),
            (vec![], None),
        ] {
            let got = ahead_alike(&clocks, &mut Vec::new());
            assert_eq!(got, want, "{clocks:?}");
        }
        let mut c = check();
        use ClockSays::{CannotTell, Slow};
        for (alike, want) in [
            (vec![slow(1.0), slow(1.3)], Slow),
            (vec![slow(1.0), slow(1.3), slow(1.2)], CannotTell),
        ] {
            let n = alike.len();
            c.clocks = alike;
            c.clocks.push(slow(4.0));
            c.alike = ahead_alike(&c.clocks, &mut c.ahead);
            assert!(c.adsb_is_late(), "{n}");
            assert!((0..n).all(|radar| c.clock_says(radar) == want), "{n}");
            assert_eq!(c.clock_says(n), Slow, "{n}");
        }
    }

    // The fit by hand: ten results of rate 1 and ten of rate -1 in range, the plots 2 s ahead and
    // 5 sigmas off, and nothing in azimuth. Centred, the squares of the rates sum to 20 and so
    // sigma is 1 / sqrt(20). With 19 results there is no figure.
    // REQ: OA-REG-098
    #[test]
    fn the_clock_fit_gives_the_slope_and_its_error() {
        let mut fit = ClockFit::default();
        for k in 0..20 {
            assert_eq!(fit.ahead_s(), None, "{k}");
            let rate = if k % 2 == 0 { 1.0 } else { -1.0 };
            fit.add([(rate, 2.0 * rate + 5.0), (0.0, 0.0)]);
        }
        let (ahead, sigma) = fit.ahead_s().unwrap();
        assert!((ahead - 2.0).abs() < 1e-9, "{ahead}");
        assert!((sigma - 1.0 / oa_ieee::sqrt(20.0)).abs() < 1e-9, "{sigma}");
        // 2 - 3 / sqrt(20) is 1.33, over the 0.6 s.
        let mut clock = Clock::default();
        *clock.now() = fit;
        clock.turn();
        assert_eq!((clock.says, clock.now().n), (ClockSays::Slow, 0));
        let mut fit = ClockFit::default();
        // Scatter past the sigmas widens the error: 20 results 3 sigmas either side of the line, in
        // pairs, sum to 180 over 37 degrees of freedom.
        for k in 0..20 {
            let rate = if k % 2 == 0 { 1.0 } else { -1.0 };
            let off = if k % 4 < 2 { 3.0 } else { -3.0 };
            fit.add([(rate, 2.0 * rate + off), (0.0, 0.0)]);
        }
        let (ahead, sigma) = fit.ahead_s().unwrap();
        assert!((ahead - 2.0).abs() < 1e-9, "{ahead}");
        let want = oa_ieee::sqrt(180.0 / 37.0 / 20.0);
        assert!((sigma - want).abs() < 1e-9, "{sigma} {want}");
        // 2 - 3 x 0.49 is 0.52, under it.
        let mut clock = Clock::default();
        *clock.now() = fit;
        clock.turn();
        assert_eq!(clock.says, ClockSays::CannotTell);
        // Fifteen results a span: the first span alone says nothing, the two together do.
        let mut clock = Clock::default();
        for want in [ClockSays::CannotTell, ClockSays::Slow] {
            for k in 0..15 {
                let rate = if k % 2 == 0 { 1.0 } else { -1.0 };
                clock.now().add([(rate, 2.0 * rate), (0.0, 0.0)]);
            }
            clock.turn();
            assert_eq!(clock.says, want);
        }
        // Fifteen results a span of a clock put right: 0.1 s and 3 / sqrt(30) are over 0.6 s, so the
        // last two spans cannot tell; with the third, 3 / sqrt(45), they can. The spans from before do not
        // count then.
        let mut clock = Clock::default();
        for (ahead, want) in [
            (2.0, ClockSays::CannotTell),
            (2.0, ClockSays::Slow),
            (0.1, ClockSays::Slow),
            (0.1, ClockSays::Slow),
            (0.1, ClockSays::Right),
        ] {
            for k in 0..15 {
                let rate = if k % 2 == 0 { 1.0 } else { -1.0 };
                clock.now().add([(rate, ahead * rate), (0.0, 0.0)]);
            }
            clock.turn();
            assert_eq!(clock.says, want);
        }
        // One result a span: ten spans are held, and then the oldest go.
        let mut clock = Clock::default();
        for k in 1..=25_u8 {
            clock.now().add([(1.0, 0.0), (0.0, 0.0)]);
            let held: u32 = clock.spans.iter().map(|fit| fit.n).sum();
            assert_eq!(held, u32::from(k.min(10)), "{k}");
            clock.turn();
        }
        // Every aircraft at one rate: nothing to fit.
        let mut fit = ClockFit::default();
        (0..30).for_each(|_| fit.add([(1.0, 7.0), (1.0, 7.0)]));
        assert_eq!(fit.ahead_s(), None);
    }

    /// A fixed run of numbers from 0 to 1, and with it a normal one.
    struct Draw(u64);

    impl Draw {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        }

        fn normal(&mut self) -> f64 {
            let radius = oa_ieee::sqrt(-2.0 * (self.next() + 1e-12).ln());
            radius * oa_math::sin_cos(core::f64::consts::TAU * self.next()).0
        }
    }

    /// Seconds from when a clock 2.5 s slow for two minutes is put right, or to `ahead_s`, until it is
    /// called right; `None` if not within half an hour. `aircraft` within 60 km at `speed` m/s, each on a
    /// course that lasts five minutes, reported each second and seen each 4.8 s with the errors the
    /// session gives a radar.
    fn time_to_clear(aircraft: usize, speed: f64, ahead_s: f64, seed: u64) -> Option<i64> {
        const RIGHT_FROM_S: i64 = 120;
        let (g, home) = (radar_geom(&site()), site());
        let mut draw = Draw(seed);
        let mut c = check();
        let mut leg = vec![[0.0; 4]; aircraft];
        for second in 0..RIGHT_FROM_S + 1_800 {
            let mut events = Vec::new();
            let ahead = if second < RIGHT_FROM_S { 2.5 } else { ahead_s };
            for (i, leg) in leg.iter_mut().enumerate() {
                let into = (second + 25 * i as i64) % 300;
                if second == 0 || into == 0 {
                    let (far, bearing, course) = (draw.next(), draw.next(), draw.next());
                    let (s, k) = oa_math::sin_cos(core::f64::consts::TAU * bearing);
                    let (e, n) = oa_math::sin_cos(core::f64::consts::TAU * course);
                    let far = 10_000.0 + 50_000.0 * oa_ieee::sqrt(far);
                    *leg = [far * s, far * k, speed * e, speed * n];
                }
                let [x, y, e, n] = *leg;
                let place = |t: f64| {
                    let lat = home.lat_deg + (y + n * t) / 111_200.0;
                    let (_, k) = oa_math::sin_cos(home.lat_deg.to_radians());
                    (lat, home.lon_deg + (x + e * t) / 111_200.0 / k)
                };
                let (lat, lon) = place(into as f64);
                let mut m = report(1 + i as u32, second * S, 0.0);
                (m.lat_e7, m.lon_e7) = ((lat * 1e7) as i32, (lon * 1e7) as i32);
                (m.vel_east_mps, m.vel_north_mps) = (e as f32, n as f32);
                events.push(adsb(m));
                // One plot in the second, 4.8 s after the last.
                let scan = (second * 10 + 7 * i as i64).div_euclid(48);
                if scan == ((second - 1) * 10 + 7 * i as i64).div_euclid(48) {
                    continue;
                }
                let (lat, lon) = place(into as f64 + 0.5 + ahead);
                let (range, az) = polar_of(&g, lat, lon, f64::from(ALT_FT) * FT);
                let mut p = plot(second * S + S / 2, 0.3, 0.0);
                p.range_m = range + home.sigma_range_m * draw.normal();
                p.az_deg = az + home.sigma_az_deg * draw.normal();
                events.push(assigned(1 + i as u32, p));
            }
            c.feed_alone(&events, 0);
            c.advance(second * S);
            if second >= RIGHT_FROM_S && c.clock_says(0) == ClockSays::Right {
                return Some(second - RIGHT_FROM_S);
            }
        }
        None
    }

    // How long the line of a clock put right stays (the table of OA-REG-098).
    #[test]
    #[ignore = "measurement"]
    fn time_to_clear_figures() {
        use std::io::Write;
        const RUNS: usize = 101;
        for ahead_s in [0.0, 0.34] {
            for aircraft in [3, 12] {
                for speed in [60.0, 75.0, 100.0, 200.0] {
                    let mut times: Vec<i64> = (0..RUNS as u64)
                        .map(|seed| {
                            time_to_clear(aircraft, speed, ahead_s, 1 + seed * 7_919)
                                .unwrap_or(i64::MAX)
                        })
                        .collect();
                    times.sort_unstable();
                    let never = times.iter().filter(|t| **t == i64::MAX).count();
                    let longest = times.iter().rev().find(|t| **t != i64::MAX);
                    writeln!(
                        std::io::stderr(),
                        "CLEAR {ahead_s} s ahead, {aircraft} aircraft, {speed} m/s: median {} s, \
                         longest {longest:?} s, {never} of {RUNS} not in 1800 s",
                        times[RUNS / 2],
                    )
                    .expect("stderr");
                }
            }
        }
    }

    // A clock put right loses its line though the last two spans seldom decide: over three slow aircraft,
    // within 4 minutes when it is right, and within half an hour when it is still 0.34 s slow.
    // REQ: OA-REG-098
    #[test]
    fn a_clock_put_right_is_cleared_over_slow_and_few_aircraft() {
        for (speed, ahead_s, most_s) in [(75.0, 0.0, 240), (60.0, 0.34, 1_800)] {
            let times: Vec<_> = (0..25)
                .map(|seed| time_to_clear(3, speed, ahead_s, 5 + seed))
                .collect();
            let in_time = times.iter().all(|t| t.is_some_and(|t| t <= most_s));
            assert!(in_time, "{speed} m/s, {ahead_s} s: {times:?}");
        }
    }
}
