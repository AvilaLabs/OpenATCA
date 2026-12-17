//! The tracker: constant velocity with bounded intervals, association by Mode S address, two
//! reports to confirm (DIS-10 to DIS-19). Fixed point throughout.

use crate::fixed::{displace_e7, offset_mm, velocity_mmps};
use crate::oaf::Report;
use std::collections::BTreeMap;

/// A report not accepted for 5 s makes its track coast.
pub const COAST_MS: i64 = 5_000;
/// A track with no accepted report for this long is dropped.
pub const DROP_MS: i64 = 60_000;
/// A tentative track needs its second report within this time.
pub const CONFIRM_MS: i64 = 60_000;
/// The table size.
pub const MAX_TRACKS: usize = 8_192;
/// A report more than this far ahead of, or behind, the clock is a clock fault.
pub const CLOCK_AHEAD_MS: i64 = 300_000;
/// Clock-fault reports in a row after which the clock moves.
pub const CLOCK_REBASE_AFTER: u32 = 50;
/// The Mode 3/A code of the US visual flight rules, as the payload gives it (four octal digits read as
/// a decimal number).
pub const VFR_CODE: u16 = 1200;
/// A Mode 3/A code counts this long after the report that gave it (three scans of 12 s).
pub const CODE_MS: i64 = 36_000;
/// Quality of an earlier report is used for this long.
pub const QUALITY_MS: i64 = 120_000;
/// Position interval half-width when a report says nothing: 0.5 NM.
pub const DEFAULT_POS_EPS_MM: i64 = 926_000;
/// Allowance for the time of a report, ms: the time is the source's, and a position can be that
/// much older than its time says (a residual of 40 m at 250 m/s seen in the recorded hour is
/// 0.15 s). It widens the position interval by the speed times this.
pub const TIME_ALLOWANCE_MS: i64 = 500;
/// Velocity interval half-width of a velocity taken from nothing, mm/s.
pub const NO_VELOCITY_EPS_MMPS: i64 = 300_000;
/// Manoeuvre allowance of the gate, mm/s^2 (6 m/s^2: a turn at about 30 degrees of bank, 0.6 g).
const MANEUVER_MMPS2: i64 = 6_000;
/// Altitude interval of a report, thousandths of a foot (50 ft).
const ALT_EPS_MFT: i64 = 50_000;
/// Vertical rate interval when the rate is reported, ft/min.
const VRATE_EPS_KNOWN_FPM: i64 = 100;
/// Vertical rate interval when it is absent (the rate is taken as zero), ft/min.
const VRATE_EPS_ABSENT_FPM: i64 = 500;

/// Half-width of the position interval from NACp, in mm (EPU bound of DO-260B table values).
fn eps_from_nac_p(n: u8) -> Option<i64> {
    let m = match n {
        1 => 18_520,
        2 => 7_408,
        3 => 3_704,
        4 => 1_852,
        5 => 926,
        6 => 556,
        7 => 185,
        8 => 93,
        9 => 30,
        10 => 10,
        11 => 3,
        _ => return None,
    };
    Some(m * 1000)
}

/// Half-width from NIC (containment radius), in mm.
fn eps_from_nic(n: u8) -> Option<i64> {
    let m = match n {
        1 => 37_040,
        2 => 14_816,
        3 => 7_408,
        4 => 3_704,
        5 => 1_852,
        6 => 1_111,
        7 => 370,
        8 => 185,
        9 => 75,
        10 => 25,
        11 => 8,
        _ => return None,
    };
    Some(m * 1000)
}

/// Half-width of the velocity interval from NACv, mm/s.
fn eps_from_nac_v(n: u8) -> i64 {
    match n {
        2 => 3_000,
        3 => 1_000,
        4 => 300,
        _ => 10_000,
    }
}

/// A value and the time it was read.
#[derive(Clone, Copy, Debug)]
struct Seen {
    value: u8,
    at_ms: i64,
}

/// A Mode 3/A code and the time of the report that gave it.
#[derive(Clone, Copy, Debug)]
struct Code {
    value: u16,
    at_ms: i64,
}

/// Everything the thread keeps of one aircraft.
#[derive(Clone, Debug)]
pub struct Track {
    pub addr: u32,
    pub confirmed: bool,
    pub ground: bool,
    /// Time of the last accepted report.
    pub t_ms: i64,
    pub lat_e7: i64,
    pub lon_e7: i64,
    pub ve_mmps: i64,
    pub vn_mmps: i64,
    /// Position interval half-width at the last report: the quality's plus the time allowance.
    pub pos_eps_mm: i64,
    /// The quality's part alone.
    pub eps_base_mm: i64,
    pub vel_eps_mmps: i64,
    pub alt_mft: Option<i64>,
    /// Vertical rate in feet per minute; absent is taken as zero.
    pub vrate_fpm: i64,
    pub vrate_eps_fpm: i64,
    pub alt_eps_mft: i64,
    challenger: Option<Report>,
    nac_p: Option<Seen>,
    nic: Option<Seen>,
    nac_v: Option<Seen>,
    code: Option<Code>,
}

/// A track's state at a later time.
#[derive(Clone, Copy, Debug)]
pub struct Pred {
    pub lat_e7: i64,
    pub lon_e7: i64,
    pub alt_mft: Option<i64>,
    pub pos_eps_mm: i64,
    pub alt_eps_mft: i64,
}

impl Track {
    fn from_report(r: &Report) -> Self {
        let mut t = Self {
            addr: r.addr,
            confirmed: false,
            ground: r.ground,
            t_ms: r.time_ms,
            lat_e7: i64::from(r.lat_e7),
            lon_e7: i64::from(r.lon_e7),
            ve_mmps: 0,
            vn_mmps: 0,
            pos_eps_mm: DEFAULT_POS_EPS_MM,
            eps_base_mm: DEFAULT_POS_EPS_MM,
            vel_eps_mmps: NO_VELOCITY_EPS_MMPS,
            alt_mft: None,
            vrate_fpm: 0,
            vrate_eps_fpm: VRATE_EPS_ABSENT_FPM,
            alt_eps_mft: ALT_EPS_MFT,
            challenger: None,
            nac_p: None,
            nic: None,
            nac_v: None,
            code: None,
        };
        t.take_report(r);
        t
    }

    fn remember_quality(&mut self, r: &Report) {
        let at = r.time_ms;
        if let Some(v) = r.nac_p {
            self.nac_p = Some(Seen {
                value: v,
                at_ms: at,
            });
        }
        if let Some(v) = r.nic {
            self.nic = Some(Seen {
                value: v,
                at_ms: at,
            });
        }
        if let Some(c) = r.squawk {
            self.code = Some(Code {
                value: c,
                at_ms: at,
            });
        }
        if let Some(v) = r.nac_v {
            self.nac_v = Some(Seen {
                value: v,
                at_ms: at,
            });
        }
    }

    /// Whether the track's Mode 3/A code at `t_ms` is the visual flight rules code: the newest code
    /// the track was given, at most 36 s before.
    pub fn on_vfr_code(&self, t_ms: i64) -> bool {
        self.code
            .is_some_and(|c| c.value == VFR_CODE && t_ms - c.at_ms <= CODE_MS)
    }

    fn fresh(s: Option<Seen>, at: i64) -> Option<u8> {
        s.filter(|s| at - s.at_ms <= QUALITY_MS).map(|s| s.value)
    }

    /// Position interval half-width a report at `at` would carry, after its own values and the
    /// remembered ones are in.
    fn pos_eps(&self, at: i64) -> i64 {
        Self::fresh(self.nac_p, at)
            .and_then(eps_from_nac_p)
            .or_else(|| Self::fresh(self.nic, at).and_then(eps_from_nic))
            .unwrap_or(DEFAULT_POS_EPS_MM)
    }

    /// Writes a report into the track (the caller has decided it is accepted).
    fn take_report(&mut self, r: &Report) {
        self.remember_quality(r);
        let new_eps = self.pos_eps(r.time_ms);
        let (lat, lon) = (i64::from(r.lat_e7), i64::from(r.lon_e7));
        match (r.gs_tenth_kt, r.track_tenth) {
            (Some(gs), Some(trk)) => {
                let (e, n) = velocity_mmps(i64::from(gs), i64::from(trk));
                self.ve_mmps = e;
                self.vn_mmps = n;
                self.vel_eps_mmps =
                    Self::fresh(self.nac_v, r.time_ms).map_or(10_000, eps_from_nac_v);
            }
            _ => {
                // Velocity from the last two accepted positions 1 to 20 s apart, else none. (For a
                // new track the "last" position is the report itself, 0 s apart.)
                let dt = r.time_ms - self.t_ms;
                if (1_000..=20_000).contains(&dt) {
                    let (n, e) = offset_mm(self.lat_e7, self.lon_e7, lat, lon);
                    self.ve_mmps = e * 1000 / dt;
                    self.vn_mmps = n * 1000 / dt;
                    self.vel_eps_mmps = (new_eps + self.eps_base_mm) * 1000 / dt;
                } else {
                    self.ve_mmps = 0;
                    self.vn_mmps = 0;
                    self.vel_eps_mmps = NO_VELOCITY_EPS_MMPS;
                }
            }
        }
        self.t_ms = r.time_ms;
        self.lat_e7 = lat;
        self.lon_e7 = lon;
        self.eps_base_mm = new_eps;
        self.pos_eps_mm =
            new_eps + speed_mmps(self.ve_mmps, self.vn_mmps) * TIME_ALLOWANCE_MS / 1000;
        self.ground = r.ground;
        self.alt_mft = r.baro_ft.map(|a| i64::from(a) * 1000);
        match r.vrate_fpm {
            Some(v) => {
                self.vrate_fpm = i64::from(v);
                self.vrate_eps_fpm = VRATE_EPS_KNOWN_FPM;
            }
            None => {
                self.vrate_fpm = 0;
                self.vrate_eps_fpm = VRATE_EPS_ABSENT_FPM;
            }
        }
    }

    /// The track's state at `t_ms` (not before its last report).
    pub fn at(&self, t_ms: i64) -> Pred {
        let dt = (t_ms - self.t_ms).max(0);
        let (lat, lon) = displace_e7(
            self.lat_e7,
            self.lon_e7,
            self.vn_mmps * dt / 1000,
            self.ve_mmps * dt / 1000,
        );
        let eps = self.pos_eps_mm + self.vel_eps_mmps * dt / 1000;
        let alt = self
            .alt_mft
            .map(|a| a + self.vrate_fpm * 1000 / 60 * dt / 1000);
        let alt_eps = self.alt_eps_mft + self.vrate_eps_fpm * 1000 / 60 * dt / 1000;
        Pred {
            lat_e7: lat,
            lon_e7: lon,
            alt_mft: alt,
            pos_eps_mm: eps,
            alt_eps_mft: alt_eps,
        }
    }

    /// Half-width of the position interval at `dt_ms` after the last report, mm.
    pub fn eps_at(&self, dt_ms: i64) -> i64 {
        self.pos_eps_mm + self.vel_eps_mmps * dt_ms.max(0) / 1000
    }

    /// Half-width of the altitude interval at `dt_ms` after the last report, thousandths of a foot.
    pub fn alt_eps_at(&self, dt_ms: i64) -> i64 {
        self.alt_eps_mft + self.vrate_eps_fpm * 1000 / 60 * dt_ms.max(0) / 1000
    }

    /// Whether the report's interval meets the predicted interval at its time (DIS-14).
    fn fits(&self, r: &Report) -> bool {
        let dt = r.time_ms - self.t_ms;
        let p = self.at(r.time_ms);
        let (n, e) = offset_mm(p.lat_e7, p.lon_e7, i64::from(r.lat_e7), i64::from(r.lon_e7));
        let man = MANEUVER_MMPS2 * dt * dt / 2_000_000;
        let obs_speed = match (r.gs_tenth_kt, r.track_tenth) {
            (Some(gs), Some(trk)) => {
                let (e, n) = velocity_mmps(i64::from(gs), i64::from(trk));
                speed_mmps(e, n)
            }
            _ => speed_mmps(self.ve_mmps, self.vn_mmps),
        };
        let obs_eps =
            self.pos_eps(r.time_ms).max(report_eps(r)) + obs_speed * TIME_ALLOWANCE_MS / 1000;
        let w = p.pos_eps_mm + man + obs_eps;
        n.abs() <= w && e.abs() <= w
    }
}

#[cfg(test)]
impl Track {
    /// A confirmed airborne track at a position with small intervals, for the alert tests.
    pub(crate) fn for_test(addr: u32, lat_e7: i64, lon_e7: i64) -> Self {
        let mut t = Self::from_report(&Report {
            addr,
            lat_e7: lat_e7 as i32,
            lon_e7: lon_e7 as i32,
            baro_ft: None,
            vrate_fpm: Some(0),
            time_ms: 0,
            gs_tenth_kt: Some(0),
            track_tenth: Some(0),
            stale: false,
            ground: false,
            source: 0,
            nic: None,
            nac_p: Some(11),
            nac_v: Some(4),
            squawk: None,
        });
        t.confirmed = true;
        t.vel_eps_mmps = 0;
        t
    }

    /// Gives the track a Mode 3/A code read at `at_ms`.
    pub(crate) fn set_code(&mut self, value: u16, at_ms: i64) {
        self.code = Some(Code { value, at_ms });
    }

    /// Zero every interval, so a test sees the minimum itself.
    pub(crate) fn no_intervals(&mut self) {
        self.pos_eps_mm = 0;
        self.eps_base_mm = 0;
        self.vel_eps_mmps = 0;
        self.alt_eps_mft = 0;
        self.vrate_eps_fpm = 0;
    }
}

/// Speed of a velocity in mm/s, as the larger component plus half the smaller (within 12 per cent of
/// the length, never under it).
fn speed_mmps(e: i64, n: i64) -> i64 {
    let (a, b) = (e.abs(), n.abs());
    a.max(b) + a.min(b) / 2
}

/// The position interval a report carries by itself, when it carries one.
fn report_eps(r: &Report) -> i64 {
    r.nac_p
        .and_then(eps_from_nac_p)
        .or_else(|| r.nic.and_then(eps_from_nic))
        .unwrap_or(0)
}

/// Counts of the tracker. Every field only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackCounts {
    pub reports_in: u64,
    pub accepted: u64,
    pub refused_non_icao: u64,
    pub refused_source: u64,
    pub refused_stale: u64,
    pub refused_out_of_order: u64,
    pub refused_duplicate_time: u64,
    pub refused_clock_ahead: u64,
    pub refused_clock_behind: u64,
    pub refused_capacity: u64,
    pub ground_no_track: u64,
    pub gate_rejects: u64,
    pub reinits: u64,
    pub tentative_restarts: u64,
    pub confirmed: u64,
    pub dropped: u64,
    pub tentative_expired: u64,
    pub clock_rebases: u64,
}

/// The track table.
#[derive(Default)]
pub struct Tracker {
    pub tracks: BTreeMap<u32, Track>,
    pub counts: TrackCounts,
    /// The latest report time accepted into the clock.
    pub clock_ms: Option<i64>,
    ahead_streak: u32,
    ahead_to: i64,
    behind_streak: u32,
    behind_to: i64,
}

/// ADS-B class sources: `adsb_icao`, `adsb_icao_nt`, `adsr_icao`, `adsb_other`, `adsr_other`, absent.
fn source_ok(s: u8) -> bool {
    matches!(s, 0 | 1 | 2 | 8 | 9 | 255)
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one report: filters it, then offers it to its track. Returns `false` when it was
    /// refused before reaching a track.
    pub fn ingest(&mut self, r: &Report) -> bool {
        if !self.admit(r) {
            return false;
        }
        self.offer(r);
        true
    }

    /// The filters and the clock (DIS-3, DIS-4). A report that passes moves the clock.
    pub fn admit(&mut self, r: &Report) -> bool {
        self.counts.reports_in += 1;
        if r.addr & 0x0100_0000 != 0 {
            self.counts.refused_non_icao += 1;
            return false;
        }
        if !source_ok(r.source) {
            self.counts.refused_source += 1;
            return false;
        }
        if r.stale {
            self.counts.refused_stale += 1;
            return false;
        }
        if let Some(c) = self.clock_ms {
            let ahead = r.time_ms > c + CLOCK_AHEAD_MS;
            let behind = r.time_ms < c - CLOCK_AHEAD_MS;
            if ahead || behind {
                // 50 in a row that agree with each other: the source's clock moved, not one report.
                // The same rule both ways: a clock a day ahead for a few frames must not hold the
                // thread there when the good reports come back (found by the poisoned-input drill).
                let (streak, to, refused) = if ahead {
                    self.behind_streak = 0;
                    (
                        &mut self.ahead_streak,
                        &mut self.ahead_to,
                        &mut self.counts.refused_clock_ahead,
                    )
                } else {
                    self.ahead_streak = 0;
                    (
                        &mut self.behind_streak,
                        &mut self.behind_to,
                        &mut self.counts.refused_clock_behind,
                    )
                };
                *refused += 1;
                if *streak > 0 && (r.time_ms - *to).abs() <= CLOCK_AHEAD_MS {
                    *streak += 1;
                } else {
                    *streak = 1;
                }
                *to = r.time_ms;
                if *streak < CLOCK_REBASE_AFTER {
                    return false;
                }
                self.counts.clock_rebases += 1;
                self.counts.dropped += self.tracks.values().filter(|t| t.confirmed).count() as u64;
                self.tracks.clear();
                self.clock_ms = None;
                self.ahead_streak = 0;
                self.behind_streak = 0;
            } else {
                self.ahead_streak = 0;
                self.behind_streak = 0;
            }
        }
        self.clock_ms = Some(self.clock_ms.map_or(r.time_ms, |c| c.max(r.time_ms)));
        true
    }

    /// Gives an admitted report to its track (DIS-10, DIS-14, DIS-15).
    pub fn offer(&mut self, r: &Report) {
        let Some(t) = self.tracks.get_mut(&r.addr) else {
            if r.ground {
                self.counts.ground_no_track += 1;
            } else if self.tracks.len() >= MAX_TRACKS {
                self.counts.refused_capacity += 1;
            } else {
                self.tracks.insert(r.addr, Track::from_report(r));
                self.counts.accepted += 1;
            }
            return;
        };
        if r.time_ms < t.t_ms {
            self.counts.refused_out_of_order += 1;
            return;
        }
        if r.time_ms == t.t_ms {
            self.counts.refused_duplicate_time += 1;
            return;
        }
        // A ground report moves a track that exists; the gate is for airborne reports.
        if r.ground || t.fits(r) {
            let gap = r.time_ms - t.t_ms;
            t.challenger = None;
            t.take_report(r);
            self.counts.accepted += 1;
            if !t.confirmed && gap <= CONFIRM_MS {
                t.confirmed = true;
                self.counts.confirmed += 1;
            }
            return;
        }
        // The report does not fit.
        if !t.confirmed {
            *t = Track::from_report(r);
            self.counts.tentative_restarts += 1;
            return;
        }
        match t.challenger.take() {
            Some(ch) if r.time_ms > ch.time_ms && Track::from_report(&ch).fits(r) => {
                let mut nt = Track::from_report(&ch);
                nt.take_report(r);
                nt.confirmed = true;
                *t = nt;
                self.counts.reinits += 1;
                self.counts.accepted += 1;
            }
            _ => {
                t.challenger = Some(r.clone());
                self.counts.gate_rejects += 1;
            }
        }
    }

    /// Drops what has aged out at `now_ms` (DIS-15, DIS-16).
    pub fn sweep(&mut self, now_ms: i64) {
        let mut gone_confirmed = 0u64;
        let mut gone_tentative = 0u64;
        self.tracks.retain(|_, t| {
            let age = now_ms - t.t_ms;
            let keep = if t.confirmed {
                age < DROP_MS
            } else {
                age <= CONFIRM_MS
            };
            if !keep {
                if t.confirmed {
                    gone_confirmed += 1;
                } else {
                    gone_tentative += 1;
                }
            }
            keep
        });
        self.counts.dropped += gone_confirmed;
        self.counts.tentative_expired += gone_tentative;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    pub(crate) fn rep(addr: u32, t_ms: i64, lat_e7: i32, lon_e7: i32) -> Report {
        Report {
            addr,
            lat_e7,
            lon_e7,
            baro_ft: Some(35_000),
            vrate_fpm: Some(0),
            time_ms: t_ms,
            gs_tenth_kt: Some(4500),
            track_tenth: Some(900),
            stale: false,
            ground: false,
            source: 0,
            nic: Some(8),
            nac_p: Some(9),
            nac_v: Some(4),
            squawk: None,
        }
    }

    const LAT: i32 = 300_000_000;
    const LON: i32 = -820_000_000;

    // Derivation: 450 kt east for 10 s is 2,315 m; at 30 N a degree of longitude is 96,486 m, so
    // the second report is 0.0239935 degree east, about 239,935 in 1e-7 degree.
    fn east_10s() -> i32 {
        LON + 239_935
    }

    // Derivation: a code counts for 36 s after the report that gave it, the edge inclusive: given at
    // 0 s, it is the VFR code at 36,000 ms and not at 36,001 ms. A newer code replaces it, and a
    // report with no code leaves it in place.
    // REQ: OA-DIS-021
    #[test]
    fn a_code_counts_for_36_s_and_a_newer_code_replaces_it() {
        let mut t = Tracker::new();
        let mut r = rep(1, 0, LAT, LON);
        r.squawk = Some(1200);
        t.ingest(&r);
        let tr = &t.tracks[&1];
        assert!(tr.on_vfr_code(0));
        assert!(tr.on_vfr_code(36_000));
        assert!(!tr.on_vfr_code(36_001));
        let mut quiet = rep(1, 10_000, LAT, east_10s());
        quiet.squawk = None;
        t.ingest(&quiet);
        assert!(t.tracks[&1].on_vfr_code(30_000));
        let mut other = rep(1, 20_000, LAT, east_10s() + 239_935);
        other.squawk = Some(2000);
        t.ingest(&other);
        assert!(!t.tracks[&1].on_vfr_code(21_000));
    }

    // Derivation: two reports of one address that agree confirm the track on the second and not
    // before; the first alone is tentative.
    // REQ: OA-DIS-006
    #[test]
    fn two_agreeing_reports_confirm() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        assert!(!t.tracks[&1].confirmed);
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        assert!(t.tracks[&1].confirmed);
        assert_eq!(t.counts.confirmed, 1);
    }

    // Derivation: a second report 48 km from the first, 10 s later, is outside the interval of a
    // 450 kt aircraft (2,315 m, plus the intervals and a 300 m manoeuvre allowance); a tentative
    // track starts over with it and stays tentative.
    // REQ: OA-DIS-006
    #[test]
    fn a_report_outside_the_interval_does_not_confirm() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, LON + 5_000_000));
        assert!(!t.tracks[&1].confirmed);
        assert_eq!(t.counts.tentative_restarts, 1);
    }

    // Derivation: five seconds after its last report the gate is the track's position interval
    // (30 m plus 0.5 s at 231.5 m/s, 115.75 m: 145.75 m), the velocity interval 0.3 m/s times 5 s (1.5 m), the manoeuvre allowance 6 m/s^2
    // times 25 s^2 over 2 (75 m) and the report's own 145.75 m: 368 m. One metre east at 30 N is
    // 103.6 in 1e-7 degree, so 340 m (35,230) is inside and 400 m (41,450) is outside.
    // REQ: OA-DIS-006
    #[test]
    fn the_gate_edge_is_the_sum_of_the_intervals() {
        let inside = rep(1, 10_000, LAT, east_10s() + 35_230);
        let outside = rep(1, 10_000, LAT, east_10s() + 41_450);
        for (r, ok) in [(inside, true), (outside, false)] {
            let mut t = Tracker::new();
            t.ingest(&rep(1, 0, LAT, LON));
            t.ingest(&rep(1, 5_000, LAT, LON + 119_967));
            let before = t.tracks[&1].t_ms;
            t.ingest(&r);
            assert_eq!(t.tracks[&1].t_ms != before, ok, "{ok}");
        }
    }

    // Derivation: a confirmed track whose next report is 30 km away holds its place and counts a
    // gate rejection; a second report that fits the stray one replaces the track, counted.
    // REQ: OA-DIS-006
    #[test]
    fn a_challenger_replaces_the_track_after_two_reports() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        let far = LAT + 3_000_000;
        t.ingest(&rep(1, 20_000, far, LON));
        assert_eq!(t.counts.gate_rejects, 1);
        assert_eq!(t.tracks[&1].t_ms, 10_000);
        t.ingest(&rep(1, 30_000, far, LON + 239_935));
        assert_eq!(t.counts.reinits, 1);
        assert_eq!(t.tracks[&1].t_ms, 30_000);
        assert!(t.tracks[&1].confirmed);
    }

    // Derivation: a stray report followed by a report that fits the original track is accepted into
    // the track and the stray one is forgotten.
    // REQ: OA-DIS-006
    #[test]
    fn a_stray_report_is_forgotten() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        t.ingest(&rep(1, 12_000, LAT + 3_000_000, LON));
        t.ingest(&rep(1, 20_000, LAT, LON + 479_870));
        assert_eq!(t.counts.reinits, 0);
        assert_eq!(t.tracks[&1].t_ms, 20_000);
    }

    // Derivation: coast is reported at 5 s and the drop is at 60 s: a track last heard at 0 is
    // present at 59,999 ms and gone at 60,000 ms; a tentative track goes after 60 s without a second.
    // REQ: OA-DIS-007
    #[test]
    fn drop_edges() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        t.ingest(&rep(2, 10_000, LAT + 1_000_000, LON));
        t.sweep(69_999);
        assert!(t.tracks.contains_key(&1));
        t.sweep(70_000);
        assert!(!t.tracks.contains_key(&1));
        assert_eq!(t.counts.dropped, 1);
        assert!(t.tracks.contains_key(&2));
        t.sweep(70_001);
        assert!(!t.tracks.contains_key(&2));
        assert_eq!(t.counts.tentative_expired, 1);
    }

    // Derivation: a non-ICAO address (bit 24), an mlat source (5), a stale report, an older time and
    // a repeated time are each refused under their own count.
    // REQ: OA-DIS-004
    #[test]
    fn refusals_are_counted_by_reason() {
        let mut t = Tracker::new();
        let mut a = rep(0x0100_0001, 0, LAT, LON);
        assert!(!t.ingest(&a));
        a = rep(1, 0, LAT, LON);
        a.source = 5;
        assert!(!t.ingest(&a));
        a.source = 0;
        a.stale = true;
        assert!(!t.ingest(&a));
        a.stale = false;
        t.ingest(&a);
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        t.ingest(&rep(1, 5_000, LAT, LON));
        let c = t.counts;
        assert_eq!(
            (c.refused_non_icao, c.refused_source, c.refused_stale),
            (1, 1, 1)
        );
        assert_eq!((c.refused_duplicate_time, c.refused_out_of_order), (1, 1));
    }

    // Derivation: a report 301 s ahead of the clock is refused; 50 in a row that agree move the
    // clock and drop the tracks; 49 do not. Behind the clock is the same: after a clock a day ahead
    // has been followed, 49 reports of the real time are refused as behind and the 50th moves the
    // clock back.
    // REQ: OA-DIS-004
    #[test]
    fn a_clock_fault_is_refused_then_followed() {
        let mut t = Tracker::new();
        t.ingest(&rep(1, 0, LAT, LON));
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        let far = 10_000 + 301_000;
        for i in 0..49 {
            assert!(!t.ingest(&rep(1, far + i, LAT, LON)));
        }
        assert_eq!(t.counts.refused_clock_ahead, 49);
        assert!(t.tracks.contains_key(&1));
        assert!(t.ingest(&rep(1, far + 49, LAT, LON)));
        assert_eq!(t.counts.clock_rebases, 1);
        assert_eq!(t.tracks.len(), 1);
        assert!(!t.tracks[&1].confirmed);
        for i in 0..49 {
            assert!(!t.ingest(&rep(1, 5_000 + i, LAT, LON)));
        }
        assert_eq!(t.counts.refused_clock_behind, 49);
        assert!(t.ingest(&rep(1, 5_049, LAT, LON)));
        assert_eq!(t.counts.clock_rebases, 2);
        assert_eq!(t.clock_ms, Some(5_049));
        // A report 299 s behind is only late, not a clock fault.
        let mut u = Tracker::new();
        u.ingest(&rep(1, 400_000, LAT, LON));
        u.ingest(&rep(2, 100_001, LAT, LON));
        assert_eq!(u.counts.refused_clock_behind, 0);
    }

    // Derivation: a report on the ground never creates a track; on a track that exists it moves it
    // and sets the ground mark.
    // REQ: OA-DIS-007
    #[test]
    fn ground_reports_do_not_create_tracks() {
        let mut t = Tracker::new();
        let mut g = rep(1, 0, LAT, LON);
        g.ground = true;
        t.ingest(&g);
        assert!(t.tracks.is_empty());
        assert_eq!(t.counts.ground_no_track, 1);
        t.ingest(&rep(1, 1_000, LAT, LON));
        g.time_ms = 2_000;
        t.ingest(&g);
        assert!(t.tracks[&1].ground);
    }

    // Derivation: with no ground speed or track the velocity is the difference of two positions
    // 10 s apart: 2,315 m east in 10 s is 231.5 m/s, with an interval of (30 m + 30 m)/10 s = 6 m/s.
    // REQ: OA-DIS-007
    #[test]
    fn velocity_from_positions_when_none_is_reported() {
        let mut a = rep(1, 0, LAT, LON);
        a.gs_tenth_kt = None;
        let mut b = rep(1, 10_000, LAT, east_10s());
        b.gs_tenth_kt = None;
        let mut t = Tracker::new();
        t.ingest(&a);
        t.ingest(&b);
        let tr = &t.tracks[&1];
        assert!((tr.ve_mmps - 231_500).abs() < 500, "{}", tr.ve_mmps);
        assert_eq!(tr.vel_eps_mmps, 6_000);
    }

    // Derivation: quality absent from a report is taken from an earlier one of the same address
    // within 120 s and not after: NACp 11 (3 m) at 0 s still holds at 100 s and is gone at 130 s.
    // REQ: OA-DIS-007
    #[test]
    fn remembered_quality_expires() {
        let mut a = rep(1, 0, LAT, LON);
        a.nac_p = Some(11);
        let mut t = Tracker::new();
        t.ingest(&a);
        let mut b = rep(1, 100_000, LAT, LON + 2_399_350);
        b.nac_p = None;
        b.nic = None;
        t.ingest(&b);
        assert_eq!(t.tracks[&1].eps_base_mm, 3_000);
        let mut c = rep(1, 230_001, LAT, LON + 5_518_450);
        c.nac_p = None;
        c.nic = None;
        t.ingest(&c);
        // The quality read at 0 s is 230 s old: the default 0.5 NM holds.
        assert_eq!(t.tracks[&1].t_ms, 230_001);
        assert_eq!(t.tracks[&1].eps_base_mm, DEFAULT_POS_EPS_MM);
    }

    // Derivation: the table holds 8,192 tracks; the 8,193rd address is refused and counted, and a
    // report of an address already in the table is still read.
    // REQ: OA-DIS-007
    #[test]
    fn the_table_is_bounded() {
        let mut t = Tracker::new();
        for i in 0..MAX_TRACKS as u32 + 5 {
            t.ingest(&rep(i + 1, 0, LAT, LON));
        }
        assert_eq!(t.tracks.len(), MAX_TRACKS);
        assert_eq!(t.counts.refused_capacity, 5);
        t.ingest(&rep(1, 10_000, LAT, east_10s()));
        assert!(t.tracks[&1].confirmed);
    }
}
