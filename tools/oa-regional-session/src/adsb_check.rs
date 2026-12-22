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
use oa_track::radar::{RadarPlot, RadarSite, NONE_ALT};
use oa_track::registration::RegState;
use oa_track::{Measurement, M_HAS_VEL, M_LOW_QUALITY, NONE_I32};

use crate::interference::{Area, AreaKind, GridCounts, Interference};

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

/// The session's ADS-B position check. A7.2: cold struct (one per session).
pub struct AdsbCheck {
    sites: Vec<RadarSite>,
    table: Box<CheckTable<TABLE_SIZE>>,
    /// The newest report of each aircraft, ascending by address.
    held: Vec<Held>,
    /// The registration of each radar, by the fusion's source ordinal, set each frame.
    bias: Vec<Option<SiteBias>>,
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

/// The plot's displacement from the carried report, metres east and north, with the covariance of
/// the radar's own noise there (the plot's sigmas, and the registration's where it is applied).
/// The range difference is slant; it is taken to the ground by the elevation the heights give.
fn displacement(held: &Held, plot: &Plot, r: &Residual) -> (f64, f64, [f64; 3]) {
    let height_m = plot
        .height_ft
        .or(held.report.altitude_ft)
        .map_or(0.0, |ft| ft * 0.3048)
        - plot.site_height_m;
    let range = r.predicted_range_m.max(1.0);
    let sin_e = oa_math::clamp_f64(height_m / range, -0.99, 0.99);
    let cos_e = oa_ieee::sqrt(1.0 - sin_e * sin_e);
    let ground = range * cos_e;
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
        Self {
            sites,
            table: Box::new(CheckTable::new()),
            held: Vec::with_capacity(TABLE_SIZE),
            bias,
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
            + self.grid.reserved_bytes()
    }

    /// Takes the fusion's events, oldest first, then `lost` more that did not fit its table.
    pub fn feed(&mut self, events: &[CheckEvent], lost: u64) {
        for event in events {
            match event {
                CheckEvent::Adsb(m) => self.adsb(m),
                CheckEvent::Plot {
                    key, radar, plot, ..
                } => self.plot(*key, usize::from(*radar), plot),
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
            Err(Refusal::AgeTooLarge | Refusal::StationaryAgeTooLarge) => {
                self.counts.no_report_in_window = self.counts.no_report_in_window.saturating_add(1);
            }
            Err(_) => self.counts.refused = self.counts.refused.saturating_add(1),
        }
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
        c.feed(
            &[adsb(report(5, 10 * S, 0.1)), adsb(report(5, 9 * S, 0.1))],
            0,
        );
        assert_eq!(c.counts.reports_seen, 2);
        assert_eq!(c.counts.reports_held, 1);
        assert_eq!(
            c.counts.reports_no_plot_in_window, 0,
            "the newer report stands"
        );
        c.feed(&[adsb(report(5, 11 * S, 0.1))], 0);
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
        c.feed(&honest(7, 1, 20, 0.3), 0);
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
            c.feed(&spoofed(9, k, k), 0);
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
            c.feed(&spoofed(9, k, k), 0);
        }
        c.advance(100 * S);
        let f = c.frame();
        assert_eq!((f.suspects, f.stale_suspects), (0, 1));
        assert!(c.is_doubtful(9), "time never clears it");
        // Five plots that agree leave three failures in the window of eight.
        for k in 0..5 {
            let t = (200 + k) * S;
            c.feed(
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
        c.feed(&[assigned(3, plot(S, 0.3, 0.0))], 0);
        c.feed(
            &[
                adsb(report(3, 10 * S, 0.3)),
                assigned(3, plot(13 * S + 1, 0.3, 0.0)),
            ],
            0,
        );
        c.feed(&[assigned(3, plot(13 * S, 0.3, 0.0))], 0);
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
        c.feed(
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
        c.feed(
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
        c.feed(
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
        c.feed(&[adsb(report(1, S, 0.3))], 0);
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
        c.feed(&events, 0);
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
            c.feed(&[adsb(report(a, 10 * S, 0.3))], 0);
            let mut low = report(a, 12 * S, 0.3);
            low.flags |= M_LOW_QUALITY;
            c.feed(&[adsb(low)], 0);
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
        c.feed(&[adsb(low)], 0);
        c.feed(&[adsb(low)], 0);
        c.feed(&[adsb(report(2, 10 * S, 0.3))], 0);
        let mut late = report(2, 71 * S, 0.3);
        late.flags |= M_LOW_QUALITY;
        c.feed(&[adsb(late)], 0);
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
                c.feed(&spoofed(a, k, 20 * i64::from(a) + k), 0);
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
            c.feed(&ev, 2);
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
        c.feed(&events, 0);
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
            c.feed(&spoofed(5, k, k), 0);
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
            c.feed(&biased(5, 0, 2 * k, (0.0, 0.5)), 0);
            c.feed(&biased(5, 1, 2 * k + 1, (0.0, 0.0)), 0);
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
            c.feed(&biased(6, 0, k, (0.0, 0.5)), 0);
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
            c.feed(&biased(5, 0, 2 * k, (0.0, 0.5)), 0);
            c.feed(&biased(5, 1, 2 * k + 1, (0.0, -0.5)), 0);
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
            c.feed(&biased(5, 0, 2 * k, (900.0, 0.0)), 0);
            c.feed(&biased(5, 2, 2 * k + 1, (0.0, 0.5)), 0);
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
            c.feed(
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
            c.feed(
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
            c.feed(&biased(4, 0, k, (30.0, 0.25)), 0);
        }
        let f = c.frame();
        assert_eq!((f.counts.checked, f.counts.checked_outside), (6, 0));
        // Uncorrected, the same plots are outside.
        let mut c = check();
        c.set_registration(0, None);
        for k in 1..=6 {
            c.feed(&biased(4, 0, k, (30.0, 0.5)), 0);
        }
        assert_eq!(c.frame().counts.checked, 0);
    }

    // A second radar's displacement counts only within 15 s.
    // REQ: OA-REG-105
    #[test]
    fn two_radars_confirm_each_other_only_within_the_pair_window() {
        let mut c = check();
        c.feed(&spoofed(5, 0, 100), 0);
        c.feed(&spoofed(5, 1, 100 + 14), 0);
        assert_eq!(c.frame().counts.confirmed_by_radars, 1);
        let mut c = check();
        c.feed(&spoofed(5, 0, 100), 0);
        c.feed(&spoofed(5, 1, 100 + 16), 0);
        let o = c.frame().counts;
        assert_eq!((o.confirmed_by_radars, o.unconfirmed_single_radar), (0, 2));
        // And the coverage: two radars within the window count once, one radar never does.
        assert_eq!(o.aircraft_with_two_radars, 0);
        let mut c = check();
        for k in 0..3 {
            c.feed(&spoofed(5, k, 100 + k), 0);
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
            c.feed(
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
}
