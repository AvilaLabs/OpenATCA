//! The adapter from decoded adsb.lol reports to tracker measurements. Core (pure): a function of
//! the reports and the settings.
//!
//! Admission has two modes ([`AdmitMode`]). **Quality** (the default, for scoring and scope replay)
//! gates with oa-truth's rules, as below. **Live** (the regional session's tracker input) never
//! removes a report for quality: every report with a valid position is tracked, whatever its
//! source type, its own NACp, NIC, SIL and version only set its measurement noise and the
//! [`M_LOW_QUALITY`] flag (a report that fails the 14 CFR 91.227 bar); the accuracy an aircraft
//! states in a report that ADS-R repeats is kept for its next reports. Truth building does not
//! use this adapter and keeps oa-truth's gate unchanged.
//!
//! Gating is oa-truth's, not a copy: [`oa_truth::quality_check`] applies the same rules (valid
//! position, readsb stale flag, ADS-B source, carried-forward NACp, NIC, SIL and version
//! gates) in the same units, and the removal reasons are `oa_truth::REMOVE_NAMES`. What differs
//! is the use of the quality: truth uses NACp to weight a smoother, the tracker uses it to set
//! the measurement covariance.
//!
//! * **Position noise** is the NACp bound as a 95 % radius divided by 2.448 per axis
//!   ([`oa_truth::SIGMA95`], the radius of a circular normal holding 95 %), times
//!   [`POS_SIGMA_SCALE`].
//! * **Velocity** (ground speed and track) enters with a per-axis sigma looked up by NACv in
//!   [`AdsbConfig::vel_sigma_mps`]; a velocity without a NACv in the carry age is used as
//!   [`DEFAULT_NACV`]. The default table is the calibrated
//!   [`NACV_VEL_SIGMA_MPS`](crate::params::NACV_VEL_SIGMA_MPS), set from the measured error of the
//!   reported velocity; the NACv bound as a 95 % radius divided by 2.448
//!   ([`NACV_BOUND_VEL_SIGMA_MPS`](crate::params::NACV_BOUND_VEL_SIGMA_MPS)) is far looser than the real error and made the filter derive
//!   its velocity from positions and lag behind accelerations. A table entry that is not
//!   positive (or is not a number) drops that velocity and counts it in `velocity_refused`.
//! * **Altitude** is barometric with the 25 ft quantisation; a row with only a geometric
//!   altitude passes it flagged geometric (the tracker counts and ignores it). A vertical rate
//!   flagged geometric by readsb is not passed.

use std::collections::{BTreeMap, BTreeSet};

use oa_adsb::{
    reports_len, reports_row, squawk_code, Reports, Squawk, F_RATE_GEOM, NONE_I32, NONE_U16,
};
use oa_track_core::source_contract::{
    FeedRule, FeedTracker, ReportKind, SourceCounts, SourceFeed, REPORT_KINDS,
};
use oa_truth::{
    nacp_epu_m, quality_check, QualityState, TruthConfig, DEFAULT_CONFIG, REMOVE_KINDS,
    REMOVE_NAMES, SIGMA95,
};

/// Canonical removal-reason index for a source report carrying the stale flag.
pub const REM_STALE: usize = oa_truth::REM_STALE;
/// Canonical removal-reason index for a report with a non-ADS-B source selector.
pub const REM_SOURCE: usize = oa_truth::REM_SOURCE;

use crate::params::{
    BARO_QUANT_FT, DEFAULT_NACV, NACV_VEL_SIGMA_MPS, POS_SIGMA_SCALE, UNKNOWN_POSITION_EPU_M,
    UNKNOWN_VEL_SIGMA_MPS, VEL_LAG_S,
};
use crate::types::{
    Measurement, M_ALT_GEOMETRIC, M_HAS_VEL, M_LOW_QUALITY, NONE_I32 as NONE_ALT, NO_IDENT,
};

const MPS_PER_KT: f64 = 0.514_444_444_444;

/// How the adapter admits a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitMode {
    /// oa-truth's gate removes a report that fails it (scoring, scope replay).
    Quality,
    /// Every report with a valid position is tracked, whatever its source type; quality only sets
    /// the noise and [`M_LOW_QUALITY`].
    Live,
}

/// Settings of the adapter. Plain record (A1); A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdsbConfig {
    /// The quality gates (oa-truth's configuration).
    pub gates: TruthConfig,
    /// Multiplier on the NACp-derived position sigma.
    pub pos_sigma_scale: f64,
    /// NACv used for a velocity with none in the carry age.
    pub default_nacv: u8,
    /// Per-axis 1-sigma velocity noise, m/s, by NACv (index 0 is unused: infinity).
    pub vel_sigma_mps: [f64; 5],
    /// Barometric altitude quantisation, feet.
    pub baro_quant_ft: u16,
    /// Whether quality removes a report. The sensor of a measurement is never configured: it is
    /// the kind of source the report came from ([`report_kind_of_source`]).
    pub admit: AdmitMode,
}

/// The design's values.
pub const DEFAULT_ADSB_CONFIG: AdsbConfig = AdsbConfig {
    gates: DEFAULT_CONFIG,
    pos_sigma_scale: POS_SIGMA_SCALE,
    default_nacv: DEFAULT_NACV,
    vel_sigma_mps: NACV_VEL_SIGMA_MPS,
    baro_quant_ft: BARO_QUANT_FT,
    admit: AdmitMode::Quality,
};

/// The live tracker input: the design's values with [`AdmitMode::Live`].
pub const LIVE_ADSB_CONFIG: AdsbConfig = AdsbConfig {
    admit: AdmitMode::Live,
    ..DEFAULT_ADSB_CONFIG
};

impl Default for AdsbConfig {
    fn default() -> Self {
        DEFAULT_ADSB_CONFIG
    }
}

/// Checks a configuration; the error names the first bad value. The velocity table must hold a
/// positive number, not NaN, for every NACv 1 to 4.
pub fn check_adsb_config(cfg: &AdsbConfig) -> Result<(), &'static str> {
    for sigma in cfg.vel_sigma_mps.iter().skip(1) {
        if sigma.is_nan() || *sigma <= 0.0 {
            return Err("vel_sigma_mps");
        }
    }
    if !(1..=4).contains(&cfg.default_nacv) {
        return Err("default_nacv");
    }
    Ok(())
}

/// The kind of source a report with readsb source type `source` came from, and so the sensor the
/// tracker is told it came from (OA-TRK-463): `adsb_icao`, `adsb_icao_nt`, `adsb_other` and a
/// file with no source column are direct ADS-B; `adsr_icao` and `adsr_other` are ADS-R;
/// `tisb_icao`, `tisb_trackfile` and `tisb_other` are TIS-B; `mlat` is multilateration; any other
/// type (ADS-C, Mode S, Mode A/C, other, unknown, or a value past the table) is [`ReportKind::Other`].
pub fn report_kind_of_source(source: u8) -> ReportKind {
    if source == oa_adsb::NONE_U8 {
        return ReportKind::Direct;
    }
    match oa_adsb::SOURCE_NAMES.get(usize::from(source)).copied() {
        Some("adsb_icao" | "adsb_icao_nt" | "adsb_other") => ReportKind::Direct,
        Some("adsr_icao" | "adsr_other") => ReportKind::Adsr,
        Some("tisb_icao" | "tisb_trackfile" | "tisb_other") => ReportKind::Tisb,
        Some("mlat") => ReportKind::Mlat,
        _ => ReportKind::Other,
    }
}

/// The rule that moves the feed state of a kind of ADS-B source (OA-TRK-464): lost when nothing of
/// the kind has been admitted for 60 s, degraded when more than half of the reports of the last
/// 60 s window (at least 10 of them) were refused. The figures are ours: no standard sets them,
/// and a window of a minute holds many reports of any kind in a busy region.
pub const ADSB_FEED_RULE: FeedRule = FeedRule {
    loss_ns: 60_000_000_000,
    window_ns: 60_000_000_000,
    degraded_percent: 50,
    min_window: 10,
};

/// The feed state of each kind of ADS-B source ([`ADSB_FEED_RULE`]).
#[derive(Clone, Debug)]
pub struct AdsbFeeds {
    tracker: FeedTracker,
}

impl Default for AdsbFeeds {
    fn default() -> Self {
        Self::new()
    }
}

impl AdsbFeeds {
    /// No kind seen.
    pub fn new() -> Self {
        AdsbFeeds {
            tracker: FeedTracker::new(ADSB_FEED_RULE),
        }
    }

    /// What each kind has seen, for a session's state.
    pub fn tracker(&self) -> &FeedTracker {
        &self.tracker
    }

    /// The same, to put a state back.
    pub fn tracker_mut(&mut self) -> &mut FeedTracker {
        &mut self.tracker
    }

    /// One report of `kind` arrived at `at_ns`, admitted by the adapter (and so given to the
    /// tracker) or refused.
    pub fn note(&mut self, kind: ReportKind, at_ns: i64, admitted: bool) {
        self.tracker.note(kind.sensor(), at_ns, admitted);
    }

    /// The state of `kind` at `now_ns`.
    pub fn state(&self, kind: ReportKind, now_ns: i64) -> SourceFeed {
        self.tracker.state(kind.sensor(), now_ns)
    }
}

/// The reasons the adapter removes a report: the first eight of oa-truth's
/// (`invalid` to `version`). The rest (`duplicate_time`, `jump`, `short_leg`, the same-time group
/// reasons) are truth building's own and are never counted here.
pub const ADSB_REFUSAL_NAMES: &[&str] = REMOVE_NAMES.split_at(oa_truth::REM_VERSION + 1).0;

/// What the adapter did for the reports of one kind of source ([`ReportKind`]). Every report is
/// in `passed` or in exactly one count of `removed`: `rows_in == passed + sum(removed)`.
/// Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindStats {
    pub rows_in: u64,
    pub passed: u64,
    /// Removed, by oa-truth's reason (`oa_truth::REMOVE_NAMES`).
    pub removed: [u64; REMOVE_KINDS],
}

/// What the adapter did. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdsbStats {
    pub rows_in: u64,
    /// Reports that became measurements.
    pub passed: u64,
    /// Reports removed, by oa-truth's reason (`oa_truth::REMOVE_NAMES`; the last two, jump and
    /// short leg, are truth's own and stay zero here).
    pub removed: [u64; REMOVE_KINDS],
    pub with_velocity: u64,
    /// Velocities used with the default NACv (quality mode) or the unknown-NACv sigma (live mode).
    pub velocity_default_nacv: u64,
    /// Live mode: reports tracked although they fail the 91.227 bar ([`M_LOW_QUALITY`]).
    pub low_quality: u64,
    /// Live mode: reports tracked with the unknown-accuracy position radius
    /// ([`UNKNOWN_POSITION_EPU_M`]).
    pub position_accuracy_unknown: u64,
    /// Velocities not used because the configured sigma for their NACv is not a positive number.
    pub velocity_refused: u64,
    pub with_altitude: u64,
    pub with_vrate: u64,
    /// Rows whose required per-aircraft carry state could not be retained at the configured cap.
    pub quality_state_capacity_refused: u64,
    /// Rows older than the newest held value; they cannot consume or replace future carry state.
    pub quality_state_order_refused: u64,
    /// Reports whose squawk is present but not four octal digits: tracked without a code
    /// ([`NO_IDENT`]), never refused for it and never given a guessed one.
    pub squawk_invalid: u64,
    /// The same counts for each kind of source, in [`ReportKind::index`] order: what ADS-R,
    /// TIS-B and multilateration reports met is counted apart from direct ADS-B's, with the
    /// reasons (a source that is not ADS-B is removed in quality mode as `source_not_adsb`).
    pub by_kind: [KindStats; REPORT_KINDS],
}

impl AdsbStats {
    /// The counts as the source contract states them (OA-TRK-461): one sensor for each kind of
    /// source that sent a report, `received == admitted + the sum of the refusals` for each.
    pub fn contract_counts(&self) -> SourceCounts {
        let mut counts = SourceCounts::new(ADSB_REFUSAL_NAMES);
        for kind in ReportKind::ALL {
            if let Some(k) = self.by_kind.get(kind.index()).filter(|k| k.rows_in > 0) {
                counts.add_tally(kind.sensor(), k.rows_in, k.passed, &k.removed);
            }
        }
        counts
    }
}

struct QualityCacheEntry {
    state: QualityState,
    expires_ns: i64,
}

/// Bounded carry-forward quality state for consecutive ADS-B frames. Entries expire only after
/// every held field is older than the configured carry interval.
pub struct AdsbQualityCache {
    entries: BTreeMap<u32, QualityCacheEntry>,
    expiries: BTreeSet<(i64, u32)>,
    capacity: usize,
}

impl AdsbQualityCache {
    /// A cache sized for one tracker population. Callers can use a smaller bound in tests.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            expiries: BTreeSet::new(),
            capacity,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn expire_before(&mut self, time_ns: i64) {
        while self
            .expiries
            .first()
            .is_some_and(|(expires_ns, _)| *expires_ns < time_ns)
        {
            let Some((expires_ns, address)) = self.expiries.pop_first() else {
                break;
            };
            if self
                .entries
                .get(&address)
                .is_some_and(|entry| entry.expires_ns == expires_ns)
            {
                self.entries.remove(&address);
            }
        }
    }

    fn update(
        &mut self,
        address: u32,
        row: &oa_adsb::Row,
        time_ns: i64,
        cfg: &TruthConfig,
    ) -> (oa_truth::QualityVerdict, bool, bool) {
        self.expire_before(time_ns);
        let regresses_state = self
            .entries
            .get(&address)
            .and_then(|entry| state_newest_quality_ns(&entry.state))
            .is_some_and(|newest| time_ns < newest);
        if regresses_state {
            let mut state = QualityState::default();
            return (quality_check(&mut state, row, time_ns, cfg), false, true);
        }
        let existing = self.entries.contains_key(&address);
        let has_room = existing || self.entries.len() < self.capacity;
        if !has_room {
            let mut state = QualityState::default();
            let verdict = quality_check(&mut state, row, time_ns, cfg);
            return (verdict, state_has_quality(&state), false);
        }

        if let Some(expires_ns) = self.entries.get(&address).map(|entry| entry.expires_ns) {
            self.expiries.remove(&(expires_ns, address));
            let (verdict, next_expiry) = if let Some(entry) = self.entries.get_mut(&address) {
                let verdict = quality_check(&mut entry.state, row, time_ns, cfg);
                (verdict, quality_expiry(&entry.state, cfg))
            } else {
                let mut state = QualityState::default();
                return (quality_check(&mut state, row, time_ns, cfg), true, false);
            };
            if let Some(expires_ns) = next_expiry {
                if let Some(entry) = self.entries.get_mut(&address) {
                    entry.expires_ns = expires_ns;
                }
                self.expiries.insert((expires_ns, address));
            } else {
                self.entries.remove(&address);
            }
            return (verdict, false, false);
        }

        let mut state = QualityState::default();
        let verdict = quality_check(&mut state, row, time_ns, cfg);
        if let Some(expires_ns) = quality_expiry(&state, cfg) {
            self.entries
                .insert(address, QualityCacheEntry { state, expires_ns });
            self.expiries.insert((expires_ns, address));
        }
        (verdict, false, false)
    }
}

impl Default for AdsbQualityCache {
    fn default() -> Self {
        Self::new(crate::params::MAX_TRACKS)
    }
}

fn state_has_quality(state: &QualityState) -> bool {
    [state.nacp, state.nic, state.sil, state.version, state.nacv]
        .iter()
        .any(|held| held.at_ns != oa_truth::HELD_NONE.at_ns)
}

fn state_newest_quality_ns(state: &QualityState) -> Option<i64> {
    [state.nacp, state.nic, state.sil, state.version, state.nacv]
        .iter()
        .map(|held| held.at_ns)
        .filter(|time_ns| *time_ns != oa_truth::HELD_NONE.at_ns)
        .max()
}

fn quality_expiry(state: &QualityState, cfg: &TruthConfig) -> Option<i64> {
    if !state_has_quality(state) {
        return None;
    }
    let carry_ns = cfg.quality_carry_ms.checked_mul(1_000_000)?;
    let newest = state_newest_quality_ns(state)?;
    Some(newest.checked_add(carry_ns).unwrap_or(i64::MAX))
}

/// Measurements of `reports`, in time order (ties by input order), and what was removed. The
/// per-aircraft carried quality values follow time order, as in oa-truth.
pub fn adsb_measurements(reports: &Reports, cfg: &AdsbConfig) -> (Vec<Measurement>, AdsbStats) {
    let mut quality = AdsbQualityCache::new(usize::MAX);
    adsb_measurements_with_cache(reports, cfg, &mut quality)
}

/// Measurements of `reports` using caller-owned bounded quality state. The ordinary
/// [`adsb_measurements`] API remains frame-local; streaming adapters keep this cache across frames.
pub fn adsb_measurements_with_cache(
    reports: &Reports,
    cfg: &AdsbConfig,
    quality: &mut AdsbQualityCache,
) -> (Vec<Measurement>, AdsbStats) {
    let (indexed, stats) = adsb_measurements_with_cache_indexed(reports, cfg, quality);
    (
        indexed
            .into_iter()
            .map(|(_, measurement)| measurement)
            .collect(),
        stats,
    )
}

/// Like [`adsb_measurements_with_cache`], retaining each measurement's exact input row index.
/// The index is assigned before quality filtering so callers can preserve source provenance
/// without matching emitted geometry back to duplicate rows.
pub fn adsb_measurements_with_cache_indexed(
    reports: &Reports,
    cfg: &AdsbConfig,
    quality: &mut AdsbQualityCache,
) -> (Vec<(usize, Measurement)>, AdsbStats) {
    let n = reports_len(reports);
    let mut order: Vec<(i64, u32)> = Vec::with_capacity(n);
    for (i, &t) in reports.time_ns.iter().enumerate() {
        order.push((t, i as u32));
    }
    order.sort_unstable();
    let mut stats = AdsbStats {
        rows_in: n as u64,
        ..AdsbStats::default()
    };
    let mut out = Vec::with_capacity(n);
    for &(t, i) in &order {
        let kind = report_kind_of_source(
            reports
                .source
                .get(i as usize)
                .copied()
                .unwrap_or(oa_adsb::NONE_U8),
        );
        let removed_before = stats.removed;
        let passed_before = stats.passed;
        if let Some(m) = adapt_report(reports, i as usize, t, kind, cfg, quality, &mut stats) {
            out.push((i as usize, m));
        }
        if let Some(k) = stats.by_kind.get_mut(kind.index()) {
            k.rows_in += 1;
            k.passed += stats.passed - passed_before;
            for ((slot, now), was) in k
                .removed
                .iter_mut()
                .zip(&stats.removed)
                .zip(&removed_before)
            {
                *slot += now - was;
            }
        }
    }
    (out, stats)
}

/// `row` as the carried quality is to read it. An ADS-R report repeats what the aircraft itself
/// said, so in live mode the values in it are kept for the reports after it as a direct report's
/// are (OA-TRK-019): the rules read it as one. Quality mode reads the source it came with and keeps
/// nothing of it, as truth does. A TIS-B report is a ground system's own and never vouches for the
/// aircraft's.
fn vouching_row(cfg: &AdsbConfig, kind: ReportKind, row: &oa_adsb::Row) -> oa_adsb::Row {
    let source = if cfg.admit == AdmitMode::Live && kind == ReportKind::Adsr {
        oa_adsb::NONE_U8
    } else {
        row.source
    };
    oa_adsb::Row { source, ..*row }
}

/// One report as a measurement of its kind's sensor, or `None` if it is removed (counted in
/// `stats`).
fn adapt_report(
    reports: &Reports,
    i: usize,
    t: i64,
    kind: ReportKind,
    cfg: &AdsbConfig,
    quality: &mut AdsbQualityCache,
    stats: &mut AdsbStats,
) -> Option<Measurement> {
    let Some(row) = reports_row(reports, i) else {
        if let Some(c) = stats.removed.first_mut() {
            *c += 1;
        }
        return None;
    };
    let vouching = vouching_row(cfg, kind, &row);
    let (v, capacity_refused, order_refused) = quality.update(row.icao, &vouching, t, &cfg.gates);
    if capacity_refused {
        stats.quality_state_capacity_refused += 1;
    }
    if order_refused {
        stats.quality_state_order_refused += 1;
    }
    let position = admit_position(cfg, &row, &v, stats)?;
    let mut m = Measurement {
        toa_ns: t,
        pos_cov_m2: [position.var, 0.0, position.var],
        vel_cov_m2s2: [0.0; 3],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: row.lat_e7,
        lon_e7: row.lon_e7,
        alt_ft: NONE_ALT,
        vrate_fpm: NONE_ALT,
        addr: row.icao,
        alt_quant_ft: 0,
        sensor: kind.sensor(),
        ident: match squawk_code(row.squawk) {
            Squawk::Code(code) => code,
            Squawk::Absent => NO_IDENT,
            Squawk::Invalid => {
                stats.squawk_invalid += 1;
                NO_IDENT
            }
        },
        flags: if position.low_quality {
            M_LOW_QUALITY
        } else {
            0
        },
        category: row.category,
        vel_lag_s: 0.0,
    };
    if row.gs_dkt != NONE_U16 && row.track_ddeg != NONE_U16 {
        let sigma = velocity_sigma(cfg, v.nacv, stats);
        if let Some(sv) = sigma {
            let speed = f64::from(row.gs_dkt) * 0.1 * MPS_PER_KT;
            let ang = (f64::from(row.track_ddeg) * 0.1).to_radians();
            let (sa, ca) = oa_math::sin_cos(ang);
            m.vel_east_mps = (speed * sa) as f32;
            m.vel_north_mps = (speed * ca) as f32;
            let vv = (sv * sv) as f32;
            m.vel_cov_m2s2 = [vv, 0.0, vv];
            m.flags |= M_HAS_VEL;
            m.vel_lag_s = VEL_LAG_S as f32;
            stats.with_velocity += 1;
        } else {
            stats.velocity_refused += 1;
        }
    }
    if row.baro_alt_ft != NONE_I32 {
        m.alt_ft = row.baro_alt_ft;
        m.alt_quant_ft = cfg.baro_quant_ft;
        stats.with_altitude += 1;
        if row.flags & F_RATE_GEOM == 0 && row.vrate_fpm != NONE_I32 {
            m.vrate_fpm = row.vrate_fpm;
            stats.with_vrate += 1;
        }
    } else if row.geom_alt_ft != NONE_I32 {
        // No barometric altitude: pass the geometric one, flagged, so the interface is
        // exercised and the tracker counts what it does not use.
        m.alt_ft = row.geom_alt_ft;
        m.flags |= M_ALT_GEOMETRIC;
    }
    stats.passed += 1;
    Some(m)
}

/// What admission decided about one report's position.
struct PositionAdmit {
    /// Per-axis position variance, m^2.
    var: f32,
    /// The report fails the 91.227 bar (live mode only; quality mode removes such a report).
    low_quality: bool,
}

/// True for the source types oa-truth keeps as ADS-B (and a file without the column).
fn adsb_source(source: u8) -> bool {
    source == oa_adsb::NONE_U8 || oa_truth::ADSB_SOURCES.contains(&source)
}

/// Whether the report fails the 14 CFR 91.227 bar: NACp under the minimum, NIC, SIL or version
/// under theirs, any of them unknown, or a source that is not ADS-B. An unknown version fails here
/// (oa-truth passes it).
fn fails_bar(v: &oa_truth::QualityVerdict, source: u8, gates: &TruthConfig) -> bool {
    !adsb_source(source)
        || v.nacp.is_none_or(|x| x < gates.min_nacp || x > 11)
        || v.nic.is_none_or(|x| x < gates.min_nic)
        || v.sil.is_none_or(|x| x < gates.required_sil)
        || v.version.is_none_or(|x| x < gates.min_version)
}

/// Admits or removes one report and sets its position noise. Quality mode removes on oa-truth's
/// verdict; live mode removes only an invalid position, and takes
/// the NACp bound (or [`UNKNOWN_POSITION_EPU_M`] when the accuracy is unknown or the source is not
/// ADS-B) as the noise.
fn admit_position(
    cfg: &AdsbConfig,
    row: &oa_adsb::Row,
    v: &oa_truth::QualityVerdict,
    stats: &mut AdsbStats,
) -> Option<PositionAdmit> {
    let live = cfg.admit == AdmitMode::Live;
    let removal = if live {
        let valid = (-900_000_000..=900_000_000).contains(&row.lat_e7)
            && (-1_800_000_000..=1_800_000_000).contains(&row.lon_e7);
        // Every source type is admitted: a row with a valid position is an aircraft. A source
        // that is not ADS-B gets the unknown-accuracy radius and fails the bar (D13).
        (!valid).then_some(oa_truth::REM_INVALID)
    } else {
        v.removal
    };
    if let Some(why) = removal {
        if let Some(c) = stats.removed.get_mut(why) {
            *c += 1;
        }
        return None;
    }
    let known_nacp = v
        .nacp
        .filter(|n| (1..=11).contains(n) && adsb_source(row.source));
    let epu = match (live, known_nacp) {
        (_, Some(n)) => nacp_epu_m(n),
        (true, None) => {
            stats.position_accuracy_unknown += 1;
            UNKNOWN_POSITION_EPU_M
        }
        (false, None) => nacp_epu_m(v.nacp.unwrap_or(0)),
    };
    let sigma = epu / SIGMA95 * cfg.pos_sigma_scale;
    if !sigma.is_finite() {
        // NACp 0 cannot pass the gate (min_nacp >= 1); a refusal here is a gate misuse.
        if let Some(c) = stats.removed.get_mut(oa_truth::REM_NACP) {
            *c += 1;
        }
        return None;
    }
    let low_quality = live && fails_bar(v, row.source, &cfg.gates);
    if low_quality {
        stats.low_quality += 1;
    }
    Some(PositionAdmit {
        var: (sigma * sigma) as f32,
        low_quality,
    })
}

/// The per-axis velocity sigma for the report's NACv, or `None` when the configured value is not
/// a positive number. Without a NACv in the carry age, quality mode uses [`DEFAULT_NACV`]'s
/// calibrated value and live mode [`UNKNOWN_VEL_SIGMA_MPS`] (the calibrated NACv 1 value of
/// 0.61 m/s is a measured error, not a bound for an unknown class).
fn velocity_sigma(cfg: &AdsbConfig, nacv: Option<u8>, stats: &mut AdsbStats) -> Option<f64> {
    let known = nacv.filter(|k| (1..=4).contains(k));
    if known.is_none() {
        stats.velocity_default_nacv += 1;
        if cfg.admit == AdmitMode::Live {
            return Some(UNKNOWN_VEL_SIGMA_MPS);
        }
    }
    cfg.vel_sigma_mps
        .get(usize::from(known.unwrap_or(cfg.default_nacv)))
        .copied()
        .filter(|x| !x.is_nan() && *x > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: the default configuration is the design's values, the quality gate and not the live
    // admission, and the live one differs from it in the admission alone.
    // REQ: OA-TRK-018
    #[test]
    fn the_default_adapter_configuration_is_the_design_one_not_the_live_one() {
        assert_eq!(AdsbConfig::default(), DEFAULT_ADSB_CONFIG);
        assert_eq!(AdsbConfig::default().admit, AdmitMode::Quality);
        assert_ne!(AdsbConfig::default(), LIVE_ADSB_CONFIG);
        assert_eq!(
            AdsbConfig {
                admit: AdmitMode::Quality,
                ..LIVE_ADSB_CONFIG
            },
            AdsbConfig::default()
        );
    }
}
