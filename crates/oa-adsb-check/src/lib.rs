#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-adsb-check: compares an aircraft's reported ADS-B position with radar plots of it (tracker
//! row w4-15, first slice). Class: core (RULESET B1, B7).
//!
//! * [`residual`]: carries one reported position to the time of one plot, predicts the slant
//!   range and azimuth the plot's site would measure, and says whether the plot is inside its
//!   bound in each.
//! * [`CheckTable`]: keeps, for up to `N` aircraft, the last results of that comparison and says
//!   whether the aircraft agrees, is suspect or has gone stale.
//!
//! The table only describes; it never removes or changes a report. Nothing here allocates after
//! construction, reads a file or a clock, or panics on any input. Every threshold is a value the
//! caller supplies in [`Config`].

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

mod geometry;
mod history;

use core::f64::consts::{PI, TAU};

use geometry::{predict, Geodetic};

/// Feet to metres, exact by definition.
pub const METRES_PER_FOOT: f64 = 0.3048;
/// The 95% radius of a circular Gaussian position error in units of its one-axis sigma:
/// `sqrt(-2 ln 0.05)`.
pub const RADIUS_95_PER_SIGMA: f64 = 2.447_746_830_680_816;
/// The largest aircraft address, 24 bits.
pub const MAX_ADDRESS: u32 = 0x00FF_FFFF;
/// The most results a window holds.
pub const MAX_WINDOW: u8 = history::MAX_WINDOW;

// The input limits below are our own choices, not FAA values.
/// The largest gate, in sigmas.
pub const MAX_GATE_SIGMAS: f64 = 100.0;
/// The largest age limit, nanoseconds (one hour).
pub const MAX_AGE_NS: u64 = 3_600_000_000_000;
/// The largest value of `Config::max_radius_95_m`, metres.
pub const MAX_RADIUS_LIMIT_M: f64 = 100_000.0;
/// The lowest and highest altitude or height, feet.
pub const MIN_HEIGHT_FT: f64 = -2_000.0;
pub const MAX_HEIGHT_FT: f64 = 100_000.0;
/// The largest speed in either direction, metres per second.
pub const MAX_SPEED_MPS: f64 = 1_000.0;
/// The lowest and highest site height, metres.
pub const MIN_SITE_HEIGHT_M: f64 = -500.0;
pub const MAX_SITE_HEIGHT_M: f64 = 9_000.0;
/// The largest slant range of a plot, metres.
pub const MAX_RANGE_M: f64 = 1_000_000.0;
/// The largest range sigma or range bias bound, metres.
pub const MAX_RANGE_ERROR_M: f64 = 10_000.0;
/// The largest azimuth sigma or azimuth bias bound, radians.
pub const MAX_AZIMUTH_ERROR_RAD: f64 = 0.5;

const NS_PER_S: f64 = 1.0e9;

/// An east and north velocity. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Velocity {
    pub east_mps: f64,
    pub north_mps: f64,
}

/// A reported ADS-B state. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Report {
    pub address: u32,
    pub time_ns: u64,
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    /// Height above the ellipsoid, feet. No pressure correction is made here.
    pub altitude_ft: Option<f64>,
    pub velocity: Option<Velocity>,
    /// The radius that holds the true position with 95% probability, metres.
    pub radius_95_m: Option<f64>,
}

/// A radar plot and the error limits of the site that made it. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Plot {
    pub site_latitude_deg: f64,
    pub site_longitude_deg: f64,
    /// Height of the site's antenna above the ellipsoid, metres.
    pub site_height_m: f64,
    pub time_ns: u64,
    pub range_m: f64,
    /// Clockwise from true north, radians in `[0, 2*pi)`.
    pub azimuth_rad: f64,
    /// Height of the target above the ellipsoid, feet.
    pub height_ft: Option<f64>,
    pub range_sigma_m: f64,
    pub azimuth_sigma_rad: f64,
    /// The site's known residual range error, added to the bound as it is.
    pub range_bias_bound_m: f64,
    /// The site's known residual azimuth error, added to the bound as it is.
    pub azimuth_bias_bound_rad: f64,
}

/// The caller's thresholds. There are no defaults. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Config {
    /// Bound width, in sigmas of the combined plot and position error.
    pub gate_sigmas: f64,
    /// Results kept per aircraft, 1 to 16.
    pub window: u8,
    /// Results outside their bound, among the newest `window`, that make an aircraft suspect.
    pub bad_needed: u8,
    /// The most the report and the plot may differ in time, nanoseconds.
    pub max_age_ns: u64,
    /// The same, for a report with no velocity.
    pub stationary_age_ns: u64,
    /// A reported 95% radius above this is refused as implausible, metres.
    pub max_radius_95_m: f64,
    /// An aircraft with no result for longer than this is stale, nanoseconds.
    pub stale_after_ns: u64,
}

/// The reason an input was refused. Each has its own count in [`RefusalCounts`].
///
/// The checks run in the order of the variants below: the config, then the report, then the plot,
/// then the pair. Inside a group the fields are checked in the order of their struct, and for
/// one field a value that is not finite comes before one out of range. The first failure wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `gate_sigmas` is not finite.
    ConfigGateNotFinite,
    /// `gate_sigmas` is not in `(0, MAX_GATE_SIGMAS]`.
    ConfigGateOutOfRange,
    /// `window` is not in `1..=16`.
    ConfigWindowOutOfRange,
    /// `bad_needed` is not in `1..=window`.
    ConfigBadNeededOutOfRange,
    /// `max_age_ns` or `stationary_age_ns` is above [`MAX_AGE_NS`].
    ConfigAgeOutOfRange,
    /// `max_radius_95_m` is not finite.
    ConfigRadiusLimitNotFinite,
    /// `max_radius_95_m` is not in `(0, MAX_RADIUS_LIMIT_M]`.
    ConfigRadiusLimitOutOfRange,
    /// The address is above [`MAX_ADDRESS`].
    AddressOutOfRange,
    /// The reported latitude or longitude is not finite.
    ReportPositionNotFinite,
    /// The reported latitude is outside `[-90, 90]` or the longitude outside `[-180, 180]`.
    ReportPositionOutOfRange,
    /// The reported altitude is not finite.
    ReportAltitudeNotFinite,
    /// The reported altitude is outside `[MIN_HEIGHT_FT, MAX_HEIGHT_FT]`.
    ReportAltitudeOutOfRange,
    /// A velocity component is not finite.
    ReportVelocityNotFinite,
    /// A velocity component is outside `[-MAX_SPEED_MPS, MAX_SPEED_MPS]`.
    ReportVelocityOutOfRange,
    /// The report has no 95% radius. Unknown quality is never taken as zero.
    RadiusMissing,
    /// The 95% radius is not finite.
    RadiusNotFinite,
    /// The 95% radius is zero or negative.
    RadiusOutOfRange,
    /// The 95% radius is above the config's `max_radius_95_m`.
    RadiusImplausible,
    /// The site latitude or longitude is not finite.
    SitePositionNotFinite,
    /// The site latitude or longitude is out of range.
    SitePositionOutOfRange,
    /// The site height is not finite.
    SiteHeightNotFinite,
    /// The site height is outside `[MIN_SITE_HEIGHT_M, MAX_SITE_HEIGHT_M]`.
    SiteHeightOutOfRange,
    /// The slant range is not finite.
    RangeNotFinite,
    /// The slant range is not in `(0, MAX_RANGE_M]`.
    RangeOutOfRange,
    /// The azimuth is not finite.
    AzimuthNotFinite,
    /// The azimuth is not in `[0, 2*pi)`.
    AzimuthOutOfRange,
    /// The plot height is not finite.
    PlotHeightNotFinite,
    /// The plot height is outside `[MIN_HEIGHT_FT, MAX_HEIGHT_FT]`.
    PlotHeightOutOfRange,
    /// A sigma is not finite.
    SigmaNotFinite,
    /// A sigma is not in `(0, max]`, the range sigma by [`MAX_RANGE_ERROR_M`] and the azimuth
    /// sigma by [`MAX_AZIMUTH_ERROR_RAD`].
    SigmaOutOfRange,
    /// A bias bound is not finite.
    BiasNotFinite,
    /// A bias bound is not in `[0, max]`, with the same maxima as the sigmas.
    BiasOutOfRange,
    /// The report and the plot differ in time by more than `max_age_ns`.
    AgeTooLarge,
    /// The report has no velocity and the times differ by more than `stationary_age_ns`.
    StationaryAgeTooLarge,
    /// Neither the report nor the plot has a height.
    NoHeight,
    /// A new address and the table is full of entries that may not be replaced.
    TableFull,
}

/// The number of [`Refusal`] variants.
pub const REFUSAL_COUNT: usize = 36;

/// Every reason, in the order of [`Refusal`] and of [`RefusalCounts::refused`].
pub const REFUSALS: [Refusal; REFUSAL_COUNT] = [
    Refusal::ConfigGateNotFinite,
    Refusal::ConfigGateOutOfRange,
    Refusal::ConfigWindowOutOfRange,
    Refusal::ConfigBadNeededOutOfRange,
    Refusal::ConfigAgeOutOfRange,
    Refusal::ConfigRadiusLimitNotFinite,
    Refusal::ConfigRadiusLimitOutOfRange,
    Refusal::AddressOutOfRange,
    Refusal::ReportPositionNotFinite,
    Refusal::ReportPositionOutOfRange,
    Refusal::ReportAltitudeNotFinite,
    Refusal::ReportAltitudeOutOfRange,
    Refusal::ReportVelocityNotFinite,
    Refusal::ReportVelocityOutOfRange,
    Refusal::RadiusMissing,
    Refusal::RadiusNotFinite,
    Refusal::RadiusOutOfRange,
    Refusal::RadiusImplausible,
    Refusal::SitePositionNotFinite,
    Refusal::SitePositionOutOfRange,
    Refusal::SiteHeightNotFinite,
    Refusal::SiteHeightOutOfRange,
    Refusal::RangeNotFinite,
    Refusal::RangeOutOfRange,
    Refusal::AzimuthNotFinite,
    Refusal::AzimuthOutOfRange,
    Refusal::PlotHeightNotFinite,
    Refusal::PlotHeightOutOfRange,
    Refusal::SigmaNotFinite,
    Refusal::SigmaOutOfRange,
    Refusal::BiasNotFinite,
    Refusal::BiasOutOfRange,
    Refusal::AgeTooLarge,
    Refusal::StationaryAgeTooLarge,
    Refusal::NoHeight,
    Refusal::TableFull,
];

impl Refusal {
    /// The slot of this reason in [`RefusalCounts::refused`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// How many results were accepted and how many inputs were refused for each reason. Counts
/// saturate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct RefusalCounts {
    pub accepted: u32,
    pub refused: [u32; REFUSAL_COUNT],
}

impl RefusalCounts {
    const ZERO: RefusalCounts = RefusalCounts {
        accepted: 0,
        refused: [0; REFUSAL_COUNT],
    };

    /// The count for one reason.
    pub fn count(&self, reason: Refusal) -> u32 {
        self.refused.get(reason.index()).copied().unwrap_or(0)
    }

    fn refuse(&mut self, reason: Refusal) {
        if let Some(c) = self.refused.get_mut(reason.index()) {
            *c = c.saturating_add(1);
        }
    }

    fn accept(&mut self) {
        self.accepted = self.accepted.saturating_add(1);
    }
}

/// How one plot compares with the carried report. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Residual {
    /// The slant range the plot's site would measure of the carried position, metres.
    pub predicted_range_m: f64,
    /// The azimuth it would measure, radians in `[0, 2*pi)`.
    pub predicted_azimuth_rad: f64,
    /// The plot's range less the predicted range, metres.
    pub range_diff_m: f64,
    /// The plot's azimuth less the predicted azimuth, radians, the shorter way round: in
    /// `[-pi, pi]`.
    pub azimuth_diff_rad: f64,
    /// The one-axis sigma of the reported position, metres.
    pub position_sigma_m: f64,
    /// The range bound used, metres.
    pub range_bound_m: f64,
    /// The azimuth bound used, radians.
    pub azimuth_bound_rad: f64,
    /// `|range_diff_m| <= range_bound_m`.
    pub range_inside: bool,
    /// `|azimuth_diff_rad| <= azimuth_bound_rad`.
    pub azimuth_inside: bool,
}

impl Residual {
    /// Whether the plot is inside its bound in both range and azimuth.
    pub fn inside(&self) -> bool {
        self.range_inside && self.azimuth_inside
    }
}

/// The one-axis sigma, metres, of a position error whose 95% radius is `radius_95_m`: the radius
/// divided by [`RADIUS_95_PER_SIGMA`], for a circular Gaussian error with equal independent
/// sigmas east and north.
pub fn position_sigma_m(radius_95_m: f64) -> f64 {
    radius_95_m / RADIUS_95_PER_SIGMA
}

fn finite_in(v: f64, lo: f64, hi: f64, not_finite: Refusal, out: Refusal) -> Result<(), Refusal> {
    if !v.is_finite() {
        Err(not_finite)
    } else if !(lo..=hi).contains(&v) {
        Err(out)
    } else {
        Ok(())
    }
}

/// Finite, above zero and at most `hi`.
fn finite_pos(v: f64, hi: f64, not_finite: Refusal, out: Refusal) -> Result<(), Refusal> {
    if !v.is_finite() {
        Err(not_finite)
    } else if v > 0.0 && v <= hi {
        Ok(())
    } else {
        Err(out)
    }
}

fn check_config(c: &Config) -> Result<(), Refusal> {
    finite_pos(
        c.gate_sigmas,
        MAX_GATE_SIGMAS,
        Refusal::ConfigGateNotFinite,
        Refusal::ConfigGateOutOfRange,
    )?;
    if !(1..=MAX_WINDOW).contains(&c.window) {
        return Err(Refusal::ConfigWindowOutOfRange);
    }
    if !(1..=c.window).contains(&c.bad_needed) {
        return Err(Refusal::ConfigBadNeededOutOfRange);
    }
    if c.max_age_ns > MAX_AGE_NS || c.stationary_age_ns > MAX_AGE_NS {
        return Err(Refusal::ConfigAgeOutOfRange);
    }
    finite_pos(
        c.max_radius_95_m,
        MAX_RADIUS_LIMIT_M,
        Refusal::ConfigRadiusLimitNotFinite,
        Refusal::ConfigRadiusLimitOutOfRange,
    )
}

/// Checks the position, the altitude and the velocity of a report.
fn check_report_state(r: &Report) -> Result<(), Refusal> {
    let (np, op) = (
        Refusal::ReportPositionNotFinite,
        Refusal::ReportPositionOutOfRange,
    );
    finite_in(r.latitude_deg, -90.0, 90.0, np, op)?;
    finite_in(r.longitude_deg, -180.0, 180.0, np, op)?;
    if let Some(alt) = r.altitude_ft {
        finite_in(
            alt,
            MIN_HEIGHT_FT,
            MAX_HEIGHT_FT,
            Refusal::ReportAltitudeNotFinite,
            Refusal::ReportAltitudeOutOfRange,
        )?;
    }
    if let Some(v) = r.velocity {
        let (nv, ov) = (
            Refusal::ReportVelocityNotFinite,
            Refusal::ReportVelocityOutOfRange,
        );
        finite_in(v.east_mps, -MAX_SPEED_MPS, MAX_SPEED_MPS, nv, ov)?;
        finite_in(v.north_mps, -MAX_SPEED_MPS, MAX_SPEED_MPS, nv, ov)?;
    }
    Ok(())
}

/// Checks a report and returns its 95% radius.
fn check_report(r: &Report, c: &Config) -> Result<f64, Refusal> {
    if r.address > MAX_ADDRESS {
        return Err(Refusal::AddressOutOfRange);
    }
    check_report_state(r)?;
    let Some(radius) = r.radius_95_m else {
        return Err(Refusal::RadiusMissing);
    };
    if !radius.is_finite() {
        return Err(Refusal::RadiusNotFinite);
    }
    if radius <= 0.0 {
        return Err(Refusal::RadiusOutOfRange);
    }
    if radius > c.max_radius_95_m {
        return Err(Refusal::RadiusImplausible);
    }
    Ok(radius)
}

fn check_plot(p: &Plot) -> Result<(), Refusal> {
    let (np, op) = (
        Refusal::SitePositionNotFinite,
        Refusal::SitePositionOutOfRange,
    );
    finite_in(p.site_latitude_deg, -90.0, 90.0, np, op)?;
    finite_in(p.site_longitude_deg, -180.0, 180.0, np, op)?;
    finite_in(
        p.site_height_m,
        MIN_SITE_HEIGHT_M,
        MAX_SITE_HEIGHT_M,
        Refusal::SiteHeightNotFinite,
        Refusal::SiteHeightOutOfRange,
    )?;
    finite_pos(
        p.range_m,
        MAX_RANGE_M,
        Refusal::RangeNotFinite,
        Refusal::RangeOutOfRange,
    )?;
    if !p.azimuth_rad.is_finite() {
        return Err(Refusal::AzimuthNotFinite);
    }
    if !(0.0..TAU).contains(&p.azimuth_rad) {
        return Err(Refusal::AzimuthOutOfRange);
    }
    if let Some(h) = p.height_ft {
        finite_in(
            h,
            MIN_HEIGHT_FT,
            MAX_HEIGHT_FT,
            Refusal::PlotHeightNotFinite,
            Refusal::PlotHeightOutOfRange,
        )?;
    }
    check_plot_errors(p)
}

/// Checks the sigmas and bias bounds of a plot.
fn check_plot_errors(p: &Plot) -> Result<(), Refusal> {
    let (ns, os) = (Refusal::SigmaNotFinite, Refusal::SigmaOutOfRange);
    finite_pos(p.range_sigma_m, MAX_RANGE_ERROR_M, ns, os)?;
    finite_pos(p.azimuth_sigma_rad, MAX_AZIMUTH_ERROR_RAD, ns, os)?;
    let (nb, ob) = (Refusal::BiasNotFinite, Refusal::BiasOutOfRange);
    finite_in(p.range_bias_bound_m, 0.0, MAX_RANGE_ERROR_M, nb, ob)?;
    finite_in(p.azimuth_bias_bound_rad, 0.0, MAX_AZIMUTH_ERROR_RAD, nb, ob)
}

/// Checks the pair and returns the height to use, metres: the report's altitude, else the plot's
/// height.
fn check_pair(r: &Report, p: &Plot, c: &Config) -> Result<f64, Refusal> {
    let age_ns = r.time_ns.abs_diff(p.time_ns);
    if age_ns > c.max_age_ns {
        return Err(Refusal::AgeTooLarge);
    }
    if r.velocity.is_none() && age_ns > c.stationary_age_ns {
        return Err(Refusal::StationaryAgeTooLarge);
    }
    match (r.altitude_ft, p.height_ft) {
        (Some(ft), _) | (None, Some(ft)) => Ok(ft * METRES_PER_FOOT),
        (None, None) => Err(Refusal::NoHeight),
    }
}

/// The plot time less the report time, seconds. Both differ by at most [`MAX_AGE_NS`], so the
/// conversion to `f64` is exact.
fn signed_age_s(report_ns: u64, plot_ns: u64) -> f64 {
    if plot_ns >= report_ns {
        (plot_ns - report_ns) as f64 / NS_PER_S
    } else {
        -((report_ns - plot_ns) as f64) / NS_PER_S
    }
}

/// `d` brought into `[-pi, pi]` by one turn, for two angles in `[0, 2*pi)`.
fn wrap_azimuth(d: f64) -> f64 {
    if d > PI {
        d - TAU
    } else if d < -PI {
        d + TAU
    } else {
        d
    }
}

/// The azimuth contribution of the position error, radians: its sigma over the ground range,
/// at most `pi` (a target over the site has no usable azimuth).
fn azimuth_position_term(sigma_m: f64, ground_m: f64) -> f64 {
    if ground_m > 0.0 {
        oa_math::min_f64(sigma_m / ground_m, PI)
    } else {
        PI
    }
}

/// Compares one report with one plot.
///
/// The reported position is carried to the plot's time by its velocity along its local east and
/// north axes (a tangent-plane step, not a geodesic). Then the slant range and azimuth the plot's
/// site would measure of it are predicted on WGS-84, from the report's altitude or else the plot's
/// height. With one-axis position sigma `s = radius_95 / 2.4477` (see [`position_sigma_m`]):
///
/// * range bound = `gate * sqrt(range_sigma^2 + s^2) + range_bias_bound`;
/// * azimuth bound = `gate * sqrt(azimuth_sigma^2 + t^2) + azimuth_bias_bound`, with
///   `t = min(s / ground_range, pi)`.
///
/// An input that is not finite or is out of range, or a missing 95% radius, is a [`Refusal`]; the
/// order of the checks is documented there.
pub fn residual(report: &Report, plot: &Plot, config: &Config) -> Result<Residual, Refusal> {
    check_config(config)?;
    let radius = check_report(report, config)?;
    check_plot(plot)?;
    let height_m = check_pair(report, plot, config)?;
    let age_s = signed_age_s(report.time_ns, plot.time_ns);
    let carry = match report.velocity {
        Some(v) => (v.east_mps * age_s, v.north_mps * age_s),
        None => (0.0, 0.0),
    };
    let predicted = predict(
        Geodetic {
            lat_deg: plot.site_latitude_deg,
            lon_deg: plot.site_longitude_deg,
            height_m: plot.site_height_m,
        },
        Geodetic {
            lat_deg: report.latitude_deg,
            lon_deg: report.longitude_deg,
            height_m,
        },
        carry,
    );
    let sigma = position_sigma_m(radius);
    let range_diff = plot.range_m - predicted.range_m;
    let azimuth_diff = wrap_azimuth(plot.azimuth_rad - predicted.azimuth_rad);
    let range_bound =
        config.gate_sigmas * oa_math::hypot(plot.range_sigma_m, sigma) + plot.range_bias_bound_m;
    let azimuth_bound = config.gate_sigmas
        * oa_math::hypot(
            plot.azimuth_sigma_rad,
            azimuth_position_term(sigma, predicted.ground_m),
        )
        + plot.azimuth_bias_bound_rad;
    Ok(Residual {
        predicted_range_m: predicted.range_m,
        predicted_azimuth_rad: predicted.azimuth_rad,
        range_diff_m: range_diff,
        azimuth_diff_rad: azimuth_diff,
        position_sigma_m: sigma,
        range_bound_m: range_bound,
        azimuth_bound_rad: azimuth_bound,
        range_inside: range_diff.abs() <= range_bound,
        azimuth_inside: azimuth_diff.abs() <= azimuth_bound,
    })
}

/// What the table says of one aircraft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Known, with no plot compared yet.
    Unchecked,
    /// Fewer than `bad_needed` of the newest `window` results are outside their bound.
    Agrees,
    /// At least `bad_needed` of the newest `window` results are outside their bound.
    Suspect,
    /// No result for longer than `stale_after_ns`. This takes precedence over the other states.
    Stale,
}

/// One aircraft in a listing. Plain data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Entry {
    pub address: u32,
    pub state: State,
    /// Results outside their bound among the newest `window`.
    pub outside_in_window: u8,
    /// Results in the window so far, at most `window`.
    pub results_in_window: u8,
    /// The time of the newest result, or of the registration if there is none, nanoseconds.
    pub last_ns: u64,
}

const EMPTY_ENTRY: Entry = Entry {
    address: 0,
    state: State::Unchecked,
    outside_in_window: 0,
    results_in_window: 0,
    last_ns: 0,
};

/// The aircraft of a table, ascending by address. Plain data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Listing<const N: usize> {
    len: usize,
    entries: [Entry; N],
}

impl<const N: usize> Listing<N> {
    /// The aircraft, ascending by address.
    pub fn entries(&self) -> &[Entry] {
        self.entries.get(..self.len).unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Copy)]
// A7.2: cold struct, size guard waived
struct Slot {
    address: u32,
    last_ns: u64,
    bits: u16,
    held: u8,
}

const EMPTY_SLOT: Slot = Slot {
    address: 0,
    last_ns: 0,
    bits: 0,
    held: 0,
};

fn is_stale(slot: &Slot, now_ns: u64, config: &Config) -> bool {
    now_ns.saturating_sub(slot.last_ns) > config.stale_after_ns
}

fn is_suspect(slot: &Slot, config: &Config) -> bool {
    history::outside_count(slot.bits, config.window) >= config.bad_needed
}

fn state_of(slot: &Slot, now_ns: u64, config: &Config) -> State {
    if is_stale(slot, now_ns, config) {
        State::Stale
    } else if slot.held == 0 {
        State::Unchecked
    } else if is_suspect(slot, config) {
        State::Suspect
    } else {
        State::Agrees
    }
}

/// The last results of up to `N` aircraft, one entry per address, in a fixed array.
///
/// Entries are kept ascending by address, so a listing never depends on the order of the calls
/// that made it. The table only describes: it holds no report and changes none.
#[derive(Debug, Clone)]
// A7.2: cold struct, size guard waived
pub struct CheckTable<const N: usize> {
    slots: [Slot; N],
    len: usize,
    counts: RefusalCounts,
}

impl<const N: usize> Default for CheckTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> CheckTable<N> {
    /// An empty table.
    pub const fn new() -> Self {
        CheckTable {
            slots: [EMPTY_SLOT; N],
            len: 0,
            counts: RefusalCounts::ZERO,
        }
    }

    /// The number of aircraft held.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no aircraft is held.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The accepted and refused counts.
    pub fn counts(&self) -> &RefusalCounts {
        &self.counts
    }

    /// Compares `report` with `plot` (see [`residual`]) and records the result for the report's
    /// address at the plot's time. A refused pair records nothing and is counted. A new address
    /// in a full table is refused with [`Refusal::TableFull`] after the pair itself passed.
    pub fn observe(
        &mut self,
        report: &Report,
        plot: &Plot,
        config: &Config,
    ) -> Result<Residual, Refusal> {
        let result = match residual(report, plot, config) {
            Ok(r) => r,
            Err(reason) => {
                self.counts.refuse(reason);
                return Err(reason);
            }
        };
        let index = match self.slot_for(report.address, plot.time_ns, config) {
            Ok(i) => i,
            Err(reason) => {
                self.counts.refuse(reason);
                return Err(reason);
            }
        };
        if let Some(slot) = self.slots.get_mut(index) {
            slot.bits = history::push(slot.bits, !result.inside());
            slot.held = history::grow(slot.held);
            if plot.time_ns > slot.last_ns {
                slot.last_ns = plot.time_ns;
            }
        }
        self.counts.accept();
        Ok(result)
    }

    /// Adds an aircraft that has no result yet, as [`State::Unchecked`] from `now_ns`. An address
    /// already held is left as it is.
    pub fn register(&mut self, address: u32, now_ns: u64, config: &Config) -> Result<(), Refusal> {
        let checked = match check_config(config) {
            Ok(()) if address > MAX_ADDRESS => Err(Refusal::AddressOutOfRange),
            other => other,
        };
        let outcome = checked.and_then(|()| self.slot_for(address, now_ns, config));
        match outcome {
            Ok(_) => Ok(()),
            Err(reason) => {
                self.counts.refuse(reason);
                Err(reason)
            }
        }
    }

    /// The state of one aircraft at `now_ns`, or `None` if it is not held.
    pub fn state(&self, address: u32, now_ns: u64, config: &Config) -> Option<State> {
        let live = self.slots.get(..self.len)?;
        live.iter()
            .find(|s| s.address == address)
            .map(|s| state_of(s, now_ns, config))
    }

    /// Every aircraft held, ascending by address, as of `now_ns`.
    pub fn list(&self, now_ns: u64, config: &Config) -> Listing<N> {
        let mut entries = [EMPTY_ENTRY; N];
        let live = self.slots.get(..self.len).unwrap_or(&[]);
        for (slot, entry) in live.iter().zip(entries.iter_mut()) {
            *entry = Entry {
                address: slot.address,
                state: state_of(slot, now_ns, config),
                outside_in_window: history::outside_count(slot.bits, config.window),
                results_in_window: history::counted(slot.held, config.window),
                last_ns: slot.last_ns,
            };
        }
        Listing {
            len: self.len,
            entries,
        }
    }

    /// Where `address` is, or where it would go.
    fn locate(&self, address: u32) -> Result<usize, usize> {
        let live = self.slots.get(..self.len).unwrap_or(&[]);
        for (pos, slot) in live.iter().enumerate() {
            if slot.address == address {
                return Ok(pos);
            }
            if slot.address > address {
                return Err(pos);
            }
        }
        Err(live.len())
    }

    /// The index of the entry for `address`, made if there is none. A full table gives way only
    /// to a stale entry that is not suspect: the oldest, the lower address among equals.
    fn slot_for(&mut self, address: u32, now_ns: u64, config: &Config) -> Result<usize, Refusal> {
        let mut at = match self.locate(address) {
            Ok(i) => return Ok(i),
            Err(pos) => pos,
        };
        if self.len >= N {
            let Some(victim) = self.victim(now_ns, config) else {
                return Err(Refusal::TableFull);
            };
            self.remove(victim);
            if victim < at {
                at -= 1;
            }
        }
        if let Some(region) = self.slots.get_mut(at..=self.len) {
            region.rotate_right(1);
        }
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = Slot {
                address,
                last_ns: now_ns,
                bits: 0,
                held: 0,
            };
        }
        self.len += 1;
        Ok(at)
    }

    /// The entry that may be replaced: the stale one that is not suspect with the oldest result.
    /// Entries run ascending by address, so a strict comparison keeps the lower address on a tie.
    fn victim(&self, now_ns: u64, config: &Config) -> Option<usize> {
        let live = self.slots.get(..self.len)?;
        let mut best: Option<(usize, u64)> = None;
        for (i, slot) in live.iter().enumerate() {
            if !is_stale(slot, now_ns, config) || is_suspect(slot, config) {
                continue;
            }
            let kept = matches!(best, Some((_, ns)) if ns <= slot.last_ns);
            if !kept {
                best = Some((i, slot.last_ns));
            }
        }
        best.map(|(i, _)| i)
    }

    fn remove(&mut self, index: usize) {
        if let Some(region) = self.slots.get_mut(index..self.len) {
            region.rotate_left(1);
        }
        self.len = self.len.saturating_sub(1);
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

    #[test]
    fn refusal_slots_are_distinct_and_in_order() {
        for (i, r) in REFUSALS.iter().enumerate() {
            assert_eq!(r.index(), i);
        }
    }

    #[test]
    fn the_radius_constant_is_sqrt_minus_two_ln_005() {
        let exact = oa_ieee::sqrt(-2.0 * oa_math::ln(0.05));
        assert!((RADIUS_95_PER_SIGMA - exact).abs() < 1e-15);
    }

    #[test]
    fn counts_saturate() {
        let mut c = RefusalCounts::ZERO;
        c.refused[3] = u32::MAX - 1;
        c.accepted = u32::MAX - 1;
        c.refuse(Refusal::ConfigBadNeededOutOfRange);
        c.accept();
        assert_eq!(c.count(Refusal::ConfigBadNeededOutOfRange), u32::MAX);
        assert_eq!(c.accepted, u32::MAX);
        c.refuse(Refusal::ConfigBadNeededOutOfRange);
        c.accept();
        assert_eq!(c.count(Refusal::ConfigBadNeededOutOfRange), u32::MAX);
        assert_eq!(c.accepted, u32::MAX);
        assert_eq!(c.count(Refusal::ConfigWindowOutOfRange), 0);
    }

    #[test]
    fn azimuth_wraps_at_pi_exactly() {
        assert_eq!(wrap_azimuth(PI), PI);
        assert_eq!(wrap_azimuth(-PI), -PI);
        assert_eq!(wrap_azimuth(PI.next_up()), PI.next_up() - TAU);
        assert_eq!(wrap_azimuth((-PI).next_down()), (-PI).next_down() + TAU);
        assert_eq!(wrap_azimuth(0.25), 0.25);
        assert_eq!(wrap_azimuth(-0.25), -0.25);
    }

    #[test]
    fn the_position_term_is_capped_at_pi() {
        assert_eq!(azimuth_position_term(1.0, 4.0), 0.25);
        assert_eq!(azimuth_position_term(4.0, 1.0), PI);
        assert_eq!(azimuth_position_term(PI, 1.0), PI);
        assert_eq!(azimuth_position_term(PI.next_up(), 1.0), PI);
        assert_eq!(azimuth_position_term(PI.next_down(), 1.0), PI.next_down());
        assert_eq!(azimuth_position_term(1.0, 0.0), PI);
        assert_eq!(azimuth_position_term(1.0, f64::MIN_POSITIVE), PI);
    }

    #[test]
    fn signed_age_has_the_sign_of_plot_less_report() {
        assert_eq!(signed_age_s(1_000_000_000, 6_000_000_000), 5.0);
        assert_eq!(signed_age_s(6_000_000_000, 1_000_000_000), -5.0);
        assert_eq!(signed_age_s(7, 7), 0.0);
    }

    fn sample() -> (Report, Plot, Config) {
        let report = Report {
            address: 1,
            time_ns: 1_000,
            latitude_deg: 1.0,
            longitude_deg: 0.0,
            altitude_ft: Some(3_000.0),
            velocity: None,
            radius_95_m: Some(100.0),
        };
        let plot = Plot {
            site_latitude_deg: 0.0,
            site_longitude_deg: 0.0,
            site_height_m: 0.0,
            time_ns: 1_000,
            range_m: 110_000.0,
            azimuth_rad: 0.0,
            height_ft: None,
            range_sigma_m: 50.0,
            azimuth_sigma_rad: 0.001,
            range_bias_bound_m: 0.0,
            azimuth_bias_bound_rad: 0.0,
        };
        let config = Config {
            gate_sigmas: 3.0,
            window: 5,
            bad_needed: 3,
            max_age_ns: 10_000_000_000,
            stationary_age_ns: 10_000_000_000,
            max_radius_95_m: 2_000.0,
            stale_after_ns: 10_000_000_000,
        };
        (report, plot, config)
    }

    #[test]
    fn the_counts_of_a_table_saturate_on_every_path() {
        let (report, plot, config) = sample();
        let other = Report {
            address: 2,
            ..report
        };
        let mut t = CheckTable::<1>::new();
        t.counts.accepted = u32::MAX - 1;
        assert!(t.observe(&report, &plot, &config).is_ok());
        assert_eq!(t.counts().accepted, u32::MAX);
        assert!(t.observe(&report, &plot, &config).is_ok());
        assert_eq!(t.counts().accepted, u32::MAX);
        // A full table, through `observe` and through `register`.
        t.counts.refused[Refusal::TableFull.index()] = u32::MAX - 1;
        assert_eq!(t.observe(&other, &plot, &config), Err(Refusal::TableFull));
        assert_eq!(t.counts().count(Refusal::TableFull), u32::MAX);
        assert_eq!(t.register(2, 1_000, &config), Err(Refusal::TableFull));
        assert_eq!(t.counts().count(Refusal::TableFull), u32::MAX);
        // A refused pair.
        let bad = Report {
            radius_95_m: None,
            ..report
        };
        t.counts.refused[Refusal::RadiusMissing.index()] = u32::MAX;
        assert_eq!(t.observe(&bad, &plot, &config), Err(Refusal::RadiusMissing));
        assert_eq!(t.counts().count(Refusal::RadiusMissing), u32::MAX);
        assert_eq!(t.counts().count(Refusal::RadiusNotFinite), 0);
    }
}
