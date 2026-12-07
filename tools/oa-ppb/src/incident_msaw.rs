//! Runs the session's terrain warning (MSAW) on the fused tracks of a recorded incident, the way
//! the conflict alert is run (`incident.rs`): once a second, with the rows stamped at that second
//! and flagged as ticks, through the session's own MSAW service built from its input manifest
//! (configuration, terrain tiles, chart). Shell (B1, B3). Aggregates and timings only.
//!
//! The altitude given is the tracker's, which on a recording is the pressure altitude of the
//! Mode C report, aged by [`AltClock`]; the recording holds no altimeter setting, so the service lowers it by its
//! allowance and counts the rows (`qnh_missing`). The ground state is unknown, as it is in a
//! session with no ground transitions.

use crate::reader::AdsReport;
use oa_msaw::{
    conservative_vrate_fpm, Alert, Grade, MsawTrack, OwnRate, F_COAST, F_IDENTITY_UNCONFIRMED,
    F_RATE_UNKNOWN, F_UNCERTAIN, GROUND_UNKNOWN,
};
use oa_regional_session::msaw_bridge::{
    load_msaw_manifest, regional_msaw_cycle, regional_msaw_new_for_profile, RegionalMsaw,
};
use oa_regional_session::surveillance::{MAX_OFFLINE_FRAMES, MAX_OFFLINE_TRACKS};
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::StateTable;
use oa_track::params::RATE_KNOWN_MAX_STD_FPS;
use oa_track::radar::NONE_ALT;
use oa_track::{TrackOutput, O_COAST, O_HAS_ALT, O_IDENTITY_UNCONFIRMED, O_UNCERTAIN};
use std::collections::HashMap;
use std::path::Path;

/// One terrain-warning episode of one track. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MsawRec {
    pub addr: u32,
    pub start_ns: i64,
    pub end_ns: i64,
    pub caution_ns: Option<i64>,
    pub warning_ns: Option<i64>,
    /// 1 caution, 2 warning.
    pub peak: u8,
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Altitude at the first cycle, feet.
    pub alt_ft: f32,
    /// Smallest predicted margin over the floor, feet (negative is below), and the floor then.
    pub worst_margin_ft: f32,
    pub worst_floor_ft: i32,
    pub ttv_min_s: f32,
}

/// What the terrain warning did over a run. A7.2: cold, one per run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MsawSummary {
    pub cycles: u64,
    /// The time of the last cycle, Unix ns: the end of the replayed tracks.
    pub last_ns: i64,
    /// Cycles the service did not evaluate (it failed and stays failed), and the first reason.
    pub failed_cycles: u64,
    pub failure: String,
    pub terrain_tiles: usize,
    pub chart_sectors: Option<usize>,
    /// Sums over the cycles of the service's counts of what it left undone or judged otherwise.
    pub rows: u64,
    pub evaluated: u64,
    pub alt_missing: u64,
    pub qnh_missing: u64,
    pub rate_unknown: u64,
    pub over_budget: u64,
    pub no_coverage: u64,
    pub below_mva: u64,
    pub rows_bad: u64,
    pub rows_over_capacity: u64,
    pub episodes: Vec<MsawRec>,
}

/// A service ready to take cycles, with the tables it publishes into.
pub struct MsawRun {
    service: RegionalMsaw,
    inhibits: InhibitTable,
    recs: HashMap<(u32, i64), MsawRec>,
    summary: MsawSummary,
}

/// The service of the input manifest at `manifest`, whose first cycle is at `first_ns`.
pub fn msaw_open(manifest: &Path, first_ns: i64) -> Result<MsawRun, String> {
    let (data, _) = load_msaw_manifest(manifest, first_ns.div_euclid(1_000_000))?;
    let service = regional_msaw_new_for_profile(data, MAX_OFFLINE_TRACKS, MAX_OFFLINE_FRAMES)?;
    Ok(MsawRun {
        service,
        inhibits: inhibits_new(),
        recs: HashMap::new(),
        summary: MsawSummary::default(),
    })
}

/// How the terrain warning is run: its input manifest and whether the aircraft's own reports give
/// it a vertical rate.
#[derive(Debug, Clone, Copy)]
pub struct MsawOptions<'a> {
    pub manifest: &'a Path,
    /// Give the service the rate of the aircraft's own ADS-B reports (OA-MSAW-018). The run that
    /// withholds the ADS-B reports from the fusion does not, so as to show the tracker alone.
    pub own_rates: bool,
}

/// The aircraft's own vertical rates from the ADS-B reports of the recording, kept as the session
/// keeps them, report by report up to the cycle. The recording carries no rate, so the rate is the
/// change of the reported altitude.
#[derive(Debug, Default)]
pub struct OwnRates {
    seen: HashMap<u32, (usize, Option<OwnRate>)>,
}

impl OwnRates {
    /// The own rate of `addr` at `t_ns`, feet per minute, from the reports `reports` of it.
    pub fn rate_fpm(&mut self, addr: u32, reports: &[AdsReport], t_ns: i64) -> Option<i32> {
        let entry = self.seen.entry(addr).or_insert((0, None));
        while let Some(r) = reports.get(entry.0).filter(|r| r.time_ns <= t_ns) {
            if r.alt_ft != NONE_ALT {
                match entry.1.as_mut() {
                    Some(own) => own.note(r.time_ns, r.alt_ft, None),
                    None => entry.1 = Some(OwnRate::new(r.time_ns, r.alt_ft, None)),
                }
            }
            entry.0 += 1;
        }
        entry.1.and_then(|own| own.rate_fpm_at(t_ns))
    }
}

/// How long each track's altitude has gone without a measurement. A fused row carries no time of
/// its last barometric report, so the clock reads it from the altitude variance: a measurement
/// does not let it grow, a second without one always does.
#[derive(Debug, Default)]
pub struct AltClock {
    seen: HashMap<u32, (f32, i64)>,
}

impl AltClock {
    /// The age of the altitude of `addr` at `t_ns`, seconds, given the variance of the row.
    pub fn age_s(&mut self, addr: u32, var_ft2: f32, t_ns: i64) -> f32 {
        let entry = self.seen.entry(addr).or_insert((var_ft2, t_ns));
        if var_ft2 <= entry.0 * (1.0 + 1e-4) {
            entry.1 = t_ns;
        }
        entry.0 = var_ft2;
        ((t_ns - entry.1) as f64 / 1e9) as f32
    }
}

/// The terrain-warning row of fused track `i`, its altitude `alt_age_s` seconds old, with the
/// aircraft's own vertical rate `own_fpm` when its reports give one. The rate is the one the
/// session gives (`oa_msaw::conservative_vrate_fpm`, flagged where the tracker's is not known).
pub fn msaw_track_of(
    out: &TrackOutput,
    i: usize,
    alt_age_s: f32,
    own_fpm: Option<i32>,
) -> Option<MsawTrack> {
    let flags = *out.flags.get(i)?;
    let mut f = 0;
    if flags & O_COAST != 0 {
        f |= F_COAST;
    }
    if flags & O_UNCERTAIN != 0 {
        f |= F_UNCERTAIN;
    }
    if flags & O_IDENTITY_UNCONFIRMED != 0 {
        f |= F_IDENTITY_UNCONFIRMED;
    }
    let has_alt = flags & O_HAS_ALT != 0;
    let std_fps = f64::from(*out.vrate_var_fps2.get(i)?).sqrt();
    let known = std_fps <= RATE_KNOWN_MAX_STD_FPS;
    let (rate, flag) = if has_alt {
        let rate = f64::from(*out.vrate_fpm.get(i)?);
        (
            conservative_vrate_fpm(rate, std_fps, known, own_fpm),
            if known { 0 } else { F_RATE_UNKNOWN },
        )
    } else {
        (f32::NAN, 0)
    };
    Some(MsawTrack {
        lat_deg: f64::from(*out.lat_e7.get(i)?) / 1e7,
        lon_deg: f64::from(*out.lon_e7.get(i)?) / 1e7,
        addr: *out.addr.get(i)?,
        vel_east_mps: *out.vel_east_mps.get(i)?,
        vel_north_mps: *out.vel_north_mps.get(i)?,
        r95_m: oa_track::r95_m_of(out.pos_cov_m2.get(i)?) as f32,
        alt_ft: if has_alt {
            *out.alt_ft.get(i)?
        } else {
            f32::NAN
        },
        vrate_fpm: rate,
        flags: f | flag,
        ground: GROUND_UNKNOWN,
        alt_age_s,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    })
}

impl MsawRun {
    /// Gives the rows of the second `time_ns` to the service and notes its alerts.
    pub fn cycle(
        &mut self,
        time_ns: i64,
        rows: &[MsawTrack],
        states: &mut StateTable,
    ) -> Result<(), String> {
        let frame =
            regional_msaw_cycle(&mut self.service, time_ns, rows, states, &mut self.inhibits)?;
        let s = &mut self.summary;
        s.cycles += 1;
        s.last_ns = time_ns;
        if frame.stats.is_none() {
            s.failed_cycles += 1;
            if s.failure.is_empty() {
                s.failure = frame.failure.clone();
            }
        }
        if let Some(c) = frame.stats {
            s.rows += c.rows;
            s.evaluated += c.evaluated;
            s.alt_missing += c.alt_missing;
            s.qnh_missing += c.qnh_missing;
            s.rate_unknown += c.rate_unknown;
            s.over_budget += c.over_budget;
            s.no_coverage += c.no_coverage;
            s.below_mva += c.below_mva;
            s.rows_bad += c.rows_bad;
            s.rows_over_capacity += c.rows_over_capacity;
        }
        s.terrain_tiles = s.terrain_tiles.max(frame.terrain_tiles.len());
        s.chart_sectors = frame.chart.as_ref().map(|c| c.sectors);
        for alert in frame.open.iter().chain(frame.closed.iter()) {
            self.note(alert);
        }
        Ok(())
    }

    fn note(&mut self, a: &Alert) {
        let peak = |g: Grade| g as u8;
        let rec = self.recs.entry((a.addr, a.start_ns)).or_insert(MsawRec {
            addr: a.addr,
            start_ns: a.start_ns,
            end_ns: a.end_ns,
            caution_ns: a.caution_ns,
            warning_ns: a.warning_ns,
            peak: peak(a.peak),
            lat_e7: a.lat_e7,
            lon_e7: a.lon_e7,
            alt_ft: a.alt_ft,
            worst_margin_ft: a.worst_margin_ft,
            worst_floor_ft: a.worst_floor_ft,
            ttv_min_s: a.ttv_min_s,
        });
        rec.end_ns = rec.end_ns.max(a.end_ns);
        rec.caution_ns = rec.caution_ns.or(a.caution_ns);
        rec.warning_ns = rec.warning_ns.or(a.warning_ns);
        rec.peak = rec.peak.max(peak(a.peak));
        if a.worst_margin_ft < rec.worst_margin_ft {
            rec.worst_margin_ft = a.worst_margin_ft;
            rec.worst_floor_ft = a.worst_floor_ft;
        }
        rec.ttv_min_s = rec.ttv_min_s.min(a.ttv_min_s);
    }

    /// The summary, the episodes in time order.
    pub fn finish(mut self) -> MsawSummary {
        self.summary.episodes = self.recs.into_values().collect();
        self.summary.episodes.sort_by_key(|r| (r.start_ns, r.addr));
        self.summary
    }
}
