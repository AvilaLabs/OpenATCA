//! Round 4: conflict alert fed by the real tracker, against the same alert fed by the true states.
//!
//! Measurement only. Pairs of level, straight aircraft converge on a known closest approach
//! (0, 2 and 8 NM) at crossing angles of 30, 90 and 180 degrees. Each pair goes through the fusion
//! layer with a radar bias per radar drawn from the registration prior, registration on. Every
//! second the tracker's rows go to `oa-ca` as the regional session builds them
//! (`append_current_track_row`, tools/oa-regional-session/src/surveillance.rs) and the alerts are
//! kept. The reference is the same cycle on the true states with a 95% radius of zero, started at
//! the first second both aircraft have a tracker row, so track initiation is not charged to it.
//!
//! Settings are the session's (`regional_ca_config`, surveillance.rs): 120 s look-ahead, 3 s
//! hysteresis, 1,000 m/s speed limit, 20 km radius cap, 10 km grid band. The volume is the
//! default of the facility preset in `oa-ca/src/preset.rs` (9,260 m, 1,000 ft, -1,000 to
//! 60,000 ft), because the session's own development volume is 1,300 m and the minimum here is
//! 5 NM. `oa-ca` opens an alert on its first cycle in conflict; no confirmation exists in it
//! (`ca_onset.rs` only measures candidates), so none is applied. No pair that violates the minimum
//! may be missed, or warned of more than ten seconds after the reference; the rest is printed, not
//! asserted.

use super::*;
use oa_ca::{
    alert_log_clear, alert_log_new, ca_cycle, ca_finish, ca_new, event_log_new, Alert, AlertLog,
    Area, CaConfig, CaState, CaTrack, EventLog, Volume, ALT_AGE_UNKNOWN_DS, F_COAST,
    F_IDENTITY_UNCONFIRMED, F_UNCERTAIN, GROUND_UNKNOWN, MAX_VOLUMES,
};
use oa_safety::net::{state_table_new, StateTable};
use oa_track::{O_IDENTITY_UNCONFIRMED, O_UNCERTAIN};

const CPA_NM: [f64; 3] = [0.0, 2.0, 8.0];
pub(super) const ANGLES: [f64; 3] = [30.0, 90.0, 180.0];
const SRC_NAMES: [&str; 3] = ["radar_only_pair", "adsb_pair", "radar_vs_adsb"];
const PAIRS_PER_CELL: u64 = 20;
pub(super) const TAIL_S: i64 = 30;
pub(super) const LATE_S: f64 = 10.0;
const BOOT_DRAWS: usize = 300;
/// A vertical rate is known to the session when its sigma is within this, ft/s
/// (`RATE_KNOWN_MAX_STD_FPS`, crates/oa-track-core/src/params.rs:129).
const RATE_KNOWN_MAX_STD_FPS: f64 = 5.0;

/// One cell of the design. Plain data.
#[derive(Clone, Copy)]
struct Cell {
    src: usize,
    diff: bool,
    angle: f64,
    cpa_nm: f64,
    new: bool,
}

impl Cell {
    fn name(&self) -> String {
        format!(
            "{} {} angle={:.0} cpa={:.0}NM {}",
            SRC_NAMES[self.src],
            if self.diff {
                "diff_radars"
            } else {
                "same_radar"
            },
            self.angle,
            self.cpa_nm,
            if self.new { "new" } else { "settled" }
        )
    }

    fn scn(&self) -> Scn {
        Scn {
            name: "pair",
            id: 30 + 2 * self.src as u64 + u64::from(self.diff),
            radars: if self.diff { 2 } else { 1 },
            adsb: self.src > 0,
            mixed: self.src == 2,
            paired: false,
        }
    }
}

fn all_cells() -> Vec<Cell> {
    let mut v = Vec::new();
    for src in 0..3 {
        for diff in [false, true] {
            for angle in ANGLES {
                for cpa_nm in CPA_NM {
                    for new in [false, true] {
                        v.push(Cell {
                            src,
                            diff,
                            angle,
                            cpa_nm,
                            new,
                        });
                    }
                }
            }
        }
    }
    v
}

/// Headings, speeds and the position of aircraft 1 relative to aircraft 0 at the closest approach.
pub(super) struct Motion {
    pub(super) head: [f64; 2],
    pub(super) speed: [f64; 2],
    pub(super) rc: (f64, f64),
}

fn vel_of(head: f64, speed: f64) -> (f64, f64) {
    let (s, c) = head.to_radians().sin_cos();
    (speed * s, speed * c)
}

pub(super) fn draw_motion(rng: &mut Rng, angle: f64, cpa_m: f64) -> Motion {
    let mut last = None;
    for _ in 0..50 {
        let h1 = 360.0 * rng.unit();
        let h2 = (h1 + sgn(rng) * angle).rem_euclid(360.0);
        let speed = [140.0 + 100.0 * rng.unit(), 140.0 + 100.0 * rng.unit()];
        let (v1, v2) = (vel_of(h1, speed[0]), vel_of(h2, speed[1]));
        let (re, rn) = (v2.0 - v1.0, v2.1 - v1.1);
        let n = re.hypot(rn);
        let side = sgn(rng);
        let m = Motion {
            head: [h1, h2],
            speed,
            rc: (-rn / n * cpa_m * side, re / n * cpa_m * side),
        };
        if n >= 60.0 {
            return m;
        }
        last = Some(m);
    }
    last.unwrap_or(Motion {
        head: [0.0, angle],
        speed: [200.0, 200.0],
        rc: (0.0, cpa_m),
    })
}

/// Position of aircraft `i` at `dt` seconds after the closest approach.
fn pos_at(m: &Motion, i: usize, dt: f64) -> (f64, f64) {
    let v = vel_of(m.head[i], m.speed[i]);
    let base = if i == 0 { (0.0, 0.0) } else { m.rc };
    (base.0 + v.0 * dt, base.1 + v.1 * dt)
}

/// True when every radar is 25 to 300 km from both aircraft over the whole run.
fn radars_clear(m: &Motion, xy: &[(f64, f64)], t0_rel: f64, tail: f64) -> bool {
    let mut t = t0_rel;
    while t <= tail {
        for i in 0..2 {
            let p = pos_at(m, i, t);
            if xy
                .iter()
                .any(|r| !(25_000.0..=300_000.0).contains(&(p.0 - r.0).hypot(p.1 - r.1)))
            {
                return false;
            }
        }
        t += 10.0;
    }
    true
}

fn draw_radars(rng: &mut Rng, diff: bool, m: &Motion, t0_rel: f64, tail: f64) -> Vec<(f64, f64)> {
    let mut xy = Vec::new();
    for _ in 0..200 {
        let (b1, r1) = (360.0 * rng.unit(), 40_000.0 + 60_000.0 * rng.unit());
        let (s, c) = b1.to_radians().sin_cos();
        xy = vec![(r1 * s, r1 * c)];
        if diff {
            let (b2, r2) = (
                b1 + 60.0 + 240.0 * rng.unit(),
                40_000.0 + 60_000.0 * rng.unit(),
            );
            let (s, c) = b2.to_radians().sin_cos();
            xy.push((r2 * s, r2 * c));
        }
        if radars_clear(m, &xy, t0_rel, tail) {
            break;
        }
    }
    xy
}

pub(super) struct Geo {
    pub(super) trajs: Vec<Traj>,
    pub(super) xy: Vec<(f64, f64)>,
    pub(super) tc_s: f64,
    pub(super) end_s: i64,
    /// Per aircraft, a window (s) in which every source loses it.
    pub(super) drops: Vec<Option<(f64, f64)>>,
}

fn make_geo(seed: u64, cell: &Cell) -> Geo {
    let mut rng = Rng::from_stream(seed, 40, 0);
    let (tc_s, t0_s) = if cell.new {
        (400.0, 190.0)
    } else {
        (500.0, 20.0)
    };
    let m = draw_motion(&mut rng, cell.angle, cell.cpa_nm * NM_M);
    let tail = TAIL_S as f64;
    let xy = draw_radars(&mut rng, cell.diff, &m, t0_s - tc_s, tail);
    let alt = 20_000.0 + 500.0 * rng.unit();
    let trajs = (0..2)
        .map(|i| {
            let p = pos_at(&m, i, t0_s - tc_s);
            Traj {
                addr: ADDR0 + i as u32,
                t0_s,
                x0: p.0,
                y0: p.1,
                heading_deg: m.head[i],
                speed_mps: m.speed[i],
                alt_ft: alt,
                segs: vec![sg(tc_s - t0_s + tail + 10.0, 0.0, 0.0)],
            }
        })
        .collect();
    Geo {
        trajs,
        xy,
        tc_s,
        end_s: tc_s as i64 + TAIL_S,
        drops: vec![None; 2],
    }
}

fn ca_config() -> CaConfig {
    let volume = Volume {
        area: Area::Box {
            lat_min_e7: -900_000_000,
            lat_max_e7: 900_000_000,
            lon_min_e7: -1_800_000_000,
            lon_max_e7: 1_800_000_000,
        },
        alt_lo_ft: -1000,
        alt_hi_ft: 60_000,
        h_m: 9260.0,
        v_ft: 1000.0,
    };
    CaConfig {
        max_tracks: 64,
        max_open: 64,
        max_candidates: 256,
        look_ahead_ns: 120 * NS,
        hysteresis_ns: 3 * NS,
        vrate_bound_fpm: 8_000.0,
        work_budget: 1_000_000,
        eval_budget: 256,
        max_speed_mps: 1000.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    }
}

/// One conflict-alert instance and the alerts it has finished.
struct CaRun {
    st: CaState,
    log: AlertLog,
    events: EventLog,
    net: StateTable,
    done: Vec<Alert>,
}

impl CaRun {
    fn new() -> Result<CaRun, String> {
        let cfg = ca_config();
        Ok(CaRun {
            st: ca_new(&cfg).map_err(String::from)?,
            log: alert_log_new(64).map_err(String::from)?,
            events: event_log_new(64).map_err(String::from)?,
            net: state_table_new(60 * NS, 0).map_err(|e| format!("{e:?}"))?,
            done: Vec::new(),
        })
    }

    fn step(&mut self, t_ns: i64, rows: &[CaTrack]) {
        alert_log_clear(&mut self.log);
        ca_cycle(
            &mut self.st,
            t_ns,
            rows,
            &mut self.log,
            &mut self.events,
            &mut self.net,
        );
        self.done.extend(self.log.items.iter().copied());
    }

    fn finish(mut self) -> Vec<Alert> {
        alert_log_clear(&mut self.log);
        ca_finish(&mut self.st, &mut self.log, &mut self.net);
        self.done.extend(self.log.items.iter().copied());
        self.done
    }
}

/// The age of a track's newest altitude at `t_ns`, in tenths of a second rounded up, as the session
/// gives it (OA-CA-064): the greatest age when no altitude has arrived yet.
fn age_ds_of(newest_ns: Option<i64>, t_ns: i64) -> u16 {
    let Some(age) = newest_ns
        .and_then(|n| t_ns.checked_sub(n))
        .filter(|a| *a >= 0)
    else {
        return ALT_AGE_UNKNOWN_DS;
    };
    u16::try_from(age.saturating_add(99_999_999) / 100_000_000).unwrap_or(ALT_AGE_UNKNOWN_DS)
}

/// The row as the session gives it to conflict alert, with the age of its newest altitude. The
/// session's bound of its own for a reported rate above the default does not arise here: the
/// simulated rates (at most 2,500 ft/min, 100 ft/min of noise) stay below the 8,333 that widens it, so the bound is the default (zero).
pub(super) fn ca_track(r: &OutRow, alt_age_ds: u16) -> CaTrack {
    let has_alt = r.flags & O_HAS_ALT != 0;
    let rate_ok = has_alt && f64::from(r.vrate_var_fps2).sqrt() <= RATE_KNOWN_MAX_STD_FPS;
    let mut flags = 0;
    for (o, c) in [
        (O_COAST, F_COAST),
        (O_UNCERTAIN, F_UNCERTAIN),
        (O_IDENTITY_UNCONFIRMED, F_IDENTITY_UNCONFIRMED),
    ] {
        if r.flags & o != 0 {
            flags |= c;
        }
    }
    CaTrack {
        lat_deg: f64::from(r.lat_e7) / 1e7,
        lon_deg: f64::from(r.lon_e7) / 1e7,
        addr: r.addr,
        vel_east_mps: r.vel_east_mps,
        vel_north_mps: r.vel_north_mps,
        r95_m: r95_m_of(&r.pos_cov_m2) as f32,
        alt_ft: if has_alt { r.alt_ft } else { f32::NAN },
        vrate_fpm: if rate_ok { r.vrate_fpm } else { f32::NAN },
        flags,
        ground: GROUND_UNKNOWN,
        alt_age_ds,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

fn true_track(frame: &Frame, tj: &Traj, t_s: f64) -> Option<CaTrack> {
    let tr = truth_at(frame, tj, t_s)?;
    Some(CaTrack {
        lat_deg: tr.lat,
        lon_deg: tr.lon,
        addr: tj.addr,
        vel_east_mps: tr.ve as f32,
        vel_north_mps: tr.vn as f32,
        r95_m: 0.0,
        alt_ft: tr.alt_ft as f32,
        vrate_fpm: tr.vr_fpm as f32,
        flags: 0,
        ground: GROUND_UNKNOWN,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    })
}

fn label_map(f: &Fusion) -> BTreeMap<u32, Vec<(i64, u32)>> {
    let log = fusion_assign_log(f);
    let mut map: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for (k, (t, l)) in log.key.iter().zip(log.t_ns.iter().zip(&log.label)) {
        map.entry(*k).or_default().push((*t, *l));
    }
    for v in map.values_mut() {
        v.sort_unstable();
    }
    map
}

fn both_present(rows: &[CaTrack], t_ns: i64, map: &BTreeMap<u32, Vec<(i64, u32)>>) -> bool {
    let has = |i: usize| {
        rows.iter().any(|r| {
            label_of(r.addr, t_ns, map)
                .and_then(ac_index)
                .is_some_and(|k| k == i)
        })
    };
    has(0) && has(1)
}

/// The outcome of one pair. Plain data.
pub(super) struct PairOut {
    pub(super) tc_s: f64,
    /// (start, end) in seconds of every alert between the two aircraft, real tracks and reference.
    pub(super) real: Vec<(f64, f64)>,
    pub(super) refr: Vec<(f64, f64)>,
    /// Alerts between two tracks of one aircraft, and alerts involving a track of neither.
    pub(super) self_alerts: u64,
    pub(super) other_alerts: u64,
    /// Seconds from the first tracker row of the later aircraft to the start of the last 120 s.
    age_at_window: f64,
    ref_clipped: bool,
    /// Every real alert, as conflict alert wrote it.
    pub(super) real_alerts: Vec<Alert>,
    /// Every plot given to the tracker: (seconds, scoring label, reported altitude).
    pub(super) plots: Vec<(f64, u32, f64)>,
    /// Each second's newest row of each track: (second, aircraft index or none, row).
    pub(super) trace: Vec<(i64, Option<usize>, OutRow)>,
}

fn pair_alerts(
    alerts: &[Alert],
    map: &BTreeMap<u32, Vec<(i64, u32)>>,
) -> (Vec<(f64, f64)>, u64, u64) {
    let (mut pairs, mut same, mut other) = (Vec::new(), 0, 0);
    for a in alerts {
        let la = label_of(a.addr_a, a.start_ns, map).and_then(ac_index);
        let lb = label_of(a.addr_b, a.start_ns, map).and_then(ac_index);
        match (la, lb) {
            (Some(x), Some(y)) if x != y => {
                pairs.push((a.start_ns as f64 / 1e9, a.end_ns as f64 / 1e9));
            }
            (Some(_), Some(_)) => same += 1,
            _ => other += 1,
        }
    }
    (pairs, same, other)
}

fn run_pair(cell: &Cell, seed: u64) -> Result<PairOut, String> {
    let g = make_geo(seed, cell);
    run_geo(&g, &cell.scn(), cell.diff, seed)
}

/// One pair through the tracker, conflict alert and the reference.
pub(super) fn run_geo(g: &Geo, scn: &Scn, diff: bool, seed: u64) -> Result<PairOut, String> {
    run_geo_scaled(g, scn, diff, seed, 1.0, None)
}

/// [`run_geo`] with each radar's bias drawn from `scale` times the registration prior, and the
/// first radar's fixed at `first` when that is given.
fn run_geo_scaled(
    g: &Geo,
    scn: &Scn,
    diff: bool,
    seed: u64,
    scale: f64,
    first: Option<(f64, f64)>,
) -> Result<PairOut, String> {
    let frame = frame_new(39.0, -98.0);
    let sites = make_sites(&frame, &g.xy, AltMode::Base);
    let biases = make_biases(seed, scn, sites.len(), true, scale, first);
    let drops = &g.drops;
    let plots: Vec<Vec<RadarPlot>> = sites
        .iter()
        .enumerate()
        .map(|(si, s)| {
            let mut rng = Rng::from_stream(seed, scn.id, 100 + si as u64);
            let mut v = site_plots(
                &frame,
                s,
                &g.trajs,
                drops,
                &mut rng,
                AltMode::Base,
                biases[si],
            );
            if diff {
                v.retain(|p| p.label == ADDR0 + si as u32);
            }
            v
        })
        .collect();
    let adsb = if scn.adsb {
        adsb_msgs(&frame, &g.trajs, drops, seed, scn, AltMode::Base)
    } else {
        Vec::new()
    };
    let mut cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    cfg.log_assign = true;
    cfg.registration = true;
    let mut f = fusion_new(&cfg, &sites).map_err(|e| format!("{e}"))?;
    let mut out = output_new(1 << 15);
    let (mut real, mut refr) = (CaRun::new()?, CaRun::new()?);
    let (mut next_p, mut next_a, mut seen) = (vec![0usize; plots.len()], 0usize, 0usize);
    let mut ref_from: Option<i64> = None;
    let mut newest_alt = [None; N_AC];
    let mut raw_rows: Vec<(i64, OutRow)> = Vec::new();
    for sec in 1..=g.end_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let from = next_p[si];
            let mut to = from;
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > from {
                fusion_plots(&mut f, si, &list[from..to]);
                for p in &list[from..to] {
                    note_alt(&mut newest_alt, p.label, p.time_ns);
                }
            }
            next_p[si] = to;
        }
        while next_a < adsb.len() && adsb[next_a].toa_ns < until {
            fusion_adsb(&mut f, &adsb[next_a]);
            note_alt(&mut newest_alt, adsb[next_a].addr, adsb[next_a].toa_ns);
            next_a += 1;
        }
        fusion_advance(&mut f, until, &mut out);
        let map = label_map(&f);
        let rows = latest_rows(&out, seen, &map, &newest_alt, until);
        for r in latest_out_rows(&out, seen) {
            raw_rows.push((sec, r));
        }
        seen = out.t_ns.len();
        real.step(until, &rows);
        if ref_from.is_none() && both_present(&rows, until, &map) {
            ref_from = Some(sec);
        }
        if ref_from.is_some() {
            let t: Vec<CaTrack> = g
                .trajs
                .iter()
                .filter_map(|tj| true_track(&frame, tj, sec as f64))
                .collect();
            refr.step(until, &t);
        }
    }
    if out.overflow != 0 {
        return Err("output rows lost".into());
    }
    let map = label_map(&f);
    let real_all = real.finish();
    let (real_pairs, self_alerts, other_alerts) = pair_alerts(&real_all, &map);
    let (ref_pairs, _, _) = pair_alerts(&refr.finish(), &BTreeMap::new());
    let first = first_rows(&out, &map);
    let later = first[0].max(first[1]);
    Ok(PairOut {
        tc_s: g.tc_s,
        real: real_pairs,
        refr: ref_pairs,
        self_alerts,
        other_alerts,
        age_at_window: g.tc_s - 120.0 - later,
        ref_clipped: ref_from.is_some_and(|s| s as f64 > g.tc_s - 120.0),
        real_alerts: real_all,
        plots: plots
            .iter()
            .flatten()
            .map(|p| (p.time_ns as f64 / 1e9, p.label, f64::from(p.alt_ft)))
            .collect(),
        trace: raw_rows
            .into_iter()
            .map(|(sec, r)| {
                let k = label_of(r.addr, r.t_ns, &map).and_then(ac_index);
                (sec, k, r)
            })
            .collect(),
    })
}

/// The newest row of each track among the rows from index `seen` on.
fn latest_rows(
    out: &TrackOutput,
    seen: usize,
    map: &BTreeMap<u32, Vec<(i64, u32)>>,
    newest_alt: &[Option<i64>; N_AC],
    t_ns: i64,
) -> Vec<CaTrack> {
    latest_out_rows(out, seen)
        .iter()
        .map(|r| {
            let newest = label_of(r.addr, r.t_ns, map)
                .and_then(ac_index)
                .and_then(|k| newest_alt.get(k).copied().flatten());
            ca_track(r, age_ds_of(newest, t_ns))
        })
        .collect()
}

/// Notes an altitude of aircraft `label` arrived at `time_ns`.
fn note_alt(newest_alt: &mut [Option<i64>; N_AC], label: u32, time_ns: i64) {
    if let Some(slot) = ac_index(label).and_then(|k| newest_alt.get_mut(k)) {
        *slot = Some(slot.map_or(time_ns, |n| n.max(time_ns)));
    }
}

fn latest_out_rows(out: &TrackOutput, seen: usize) -> Vec<OutRow> {
    let mut latest: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, &t) in out.t_ns.iter().enumerate().skip(seen) {
        let e = latest.entry(out.addr[i]).or_insert(i);
        if t >= out.t_ns[*e] {
            *e = i;
        }
    }
    latest.values().map(|&i| out_row(out, i)).collect()
}

/// Row `i` of the table as a row, as the session reads it.
fn out_row(o: &TrackOutput, i: usize) -> OutRow {
    OutRow {
        t_ns: o.t_ns[i],
        addr: o.addr[i],
        ident: o.ident[i],
        ident_ns: o.ident_ns[i],
        ident_conflict: o.ident_conflict[i],
        lat_e7: o.lat_e7[i],
        lon_e7: o.lon_e7[i],
        vel_east_mps: o.vel_east_mps[i],
        vel_north_mps: o.vel_north_mps[i],
        pos_cov_m2: o.pos_cov_m2[i],
        vel_cov_m2s2: o.vel_cov_m2s2[i],
        turn_rate_rps: o.turn_rate_rps[i],
        alt_ft: o.alt_ft[i],
        alt_var_ft2: o.alt_var_ft2[i],
        vrate_fpm: o.vrate_fpm[i],
        vrate_var_fps2: o.vrate_var_fps2[i],
        mu_h: o.mu_h[i],
        mu_v: o.mu_v[i],
        flags: o.flags[i],
    }
}

/// Seconds of the first row of each aircraft's tracks; infinite if never tracked.
fn first_rows(out: &TrackOutput, map: &BTreeMap<u32, Vec<(i64, u32)>>) -> [f64; 2] {
    let mut first = [f64::INFINITY; 2];
    for (i, &t) in out.t_ns.iter().enumerate() {
        if let Some(k) = label_of(out.addr[i], t, map).and_then(ac_index) {
            if let Some(slot) = first.get_mut(k) {
                *slot = slot.min(t as f64 / 1e9);
            }
        }
    }
    first
}

/// Linear-interpolated quantile; NaN for no data.
pub(super) fn quant(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut x = v.to_vec();
    x.sort_by(|a, b| a.total_cmp(b));
    let pos = q * (x.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    x[lo] + (x[hi] - x[lo]) * (pos - lo as f64)
}

/// 95% interval of a statistic of the pairs, resampling whole pairs.
fn ci95(n: usize, f: &dyn Fn(&[usize]) -> f64) -> (f64, f64) {
    let mut rng = Rng::from_seed(4_242);
    let mut v = Vec::new();
    for _ in 0..BOOT_DRAWS {
        let idx: Vec<usize> = (0..n)
            .map(|_| ((rng.unit() * n as f64) as usize).min(n.saturating_sub(1)))
            .collect();
        let x = f(&idx);
        if x.is_finite() {
            v.push(x);
        }
    }
    if v.len() < BOOT_DRAWS / 2 {
        return (f64::NAN, f64::NAN);
    }
    (quant(&v, 0.025), quant(&v, 0.975))
}

/// Lead time, seconds before the closest approach, of the first alert that starts by then.
pub(super) fn lead(alerts: &[(f64, f64)], tc: f64) -> Option<f64> {
    alerts
        .iter()
        .filter(|a| a.0 <= tc + 0.5)
        .map(|a| tc - a.0)
        .max_by(|a, b| a.total_cmp(b))
}

fn pick<'a>(p: &'a [&PairOut], idx: &[usize]) -> Vec<&'a PairOut> {
    idx.iter().filter_map(|&i| p.get(i).copied()).collect()
}

fn frac(p: &[&PairOut], f: &dyn Fn(&PairOut) -> bool) -> f64 {
    if p.is_empty() {
        return f64::NAN;
    }
    p.iter().filter(|x| f(x)).count() as f64 / p.len() as f64
}

fn real_lead(x: &PairOut) -> Option<f64> {
    lead(&x.real, x.tc_s)
}

fn ref_lead(x: &PairOut) -> Option<f64> {
    lead(&x.refr, x.tc_s)
}

/// Real lead minus reference lead for the pairs where both alerted; negative is later.
fn diffs(p: &[&PairOut]) -> Vec<f64> {
    p.iter()
        .filter_map(|x| Some(real_lead(x)? - ref_lead(x)?))
        .collect()
}

fn show_frac(p: &[&PairOut], f: &dyn Fn(&PairOut) -> bool) -> String {
    let (lo, hi) = ci95(p.len(), &|i| frac(&pick(p, i), f));
    format!("{:.2} [{lo:.2},{hi:.2}]", frac(p, f))
}

fn show_q(v: &[f64], q: f64, boot: bool) -> String {
    if v.is_empty() {
        return "n/a".into();
    }
    if !boot {
        return format!("{:.0}", quant(v, q));
    }
    let (lo, hi) = ci95(v.len(), &|i| {
        quant(&i.iter().map(|&k| v[k]).collect::<Vec<_>>(), q)
    });
    format!("{:.0} [{lo:.0},{hi:.0}]", quant(v, q))
}

fn leads(p: &[&PairOut], f: fn(&PairOut) -> Option<f64>) -> Vec<f64> {
    p.iter().filter_map(|x| f(x)).collect()
}

/// A violation cell (closest approach inside the minimum): misses and lead times.
fn violation_line(p: &[&PairOut]) -> String {
    let (rl, fl) = (leads(p, real_lead), leads(p, ref_lead));
    let d = diffs(p);
    let lost = p
        .iter()
        .filter(|x| ref_lead(x).is_some() && real_lead(x).is_none())
        .count();
    let late = d.iter().filter(|&&x| x < -LATE_S).count();
    format!(
        "pairs={} miss_real={} miss_ref={} missed_that_ref_warns={lost} | lead_s real p5/p50/p95={}/{}/{} (n={}) ref={}/{}/{} (n={}) | diff_real_minus_ref p5={} p50={} (n={}) later_than_{LATE_S:.0}s={late}",
        p.len(),
        show_frac(p, &|x| real_lead(x).is_none()),
        show_frac(p, &|x| ref_lead(x).is_none()),
        show_q(&rl, 0.05, false),
        show_q(&rl, 0.5, false),
        show_q(&rl, 0.95, false),
        rl.len(),
        show_q(&fl, 0.05, false),
        show_q(&fl, 0.5, false),
        show_q(&fl, 0.95, false),
        fl.len(),
        show_q(&d, 0.05, true),
        show_q(&d, 0.5, false),
        d.len()
    )
}

/// A cell with no violation: how often it alerts and for how long.
fn clear_line(p: &[&PairOut]) -> String {
    let dur: Vec<f64> = p
        .iter()
        .flat_map(|x| x.real.iter().map(|a| a.1 - a.0))
        .collect();
    let per_pair: Vec<f64> = p
        .iter()
        .filter(|x| !x.real.is_empty())
        .map(|x| x.real.iter().map(|a| a.1 - a.0).sum())
        .collect();
    format!(
        "pairs={} alerted_real={} alerted_ref={} | alerts={} duration_s p50/p95/max={}/{}/{} per alerted pair total_s p50/max={}/{}",
        p.len(),
        show_frac(p, &|x| !x.real.is_empty()),
        show_frac(p, &|x| !x.refr.is_empty()),
        dur.len(),
        show_q(&dur, 0.5, false),
        show_q(&dur, 0.95, false),
        show_q(&dur, 1.0, false),
        show_q(&per_pair, 0.5, false),
        show_q(&per_pair, 1.0, false)
    )
}

fn report_cells(res: &[(Cell, Vec<PairOut>)]) -> String {
    let mut s = String::from("== per cell: conflict alert on the real tracker's rows against the same alert on true states (r95 = 0 in the reference) ==\n  lead = seconds from the first alert to the closest approach; diff = real lead minus reference lead over pairs both alerted (negative is later)\n");
    for (cell, pairs) in res {
        let p: Vec<&PairOut> = pairs.iter().collect();
        let body = if cell.cpa_nm * NM_M < 9260.0 {
            violation_line(&p)
        } else {
            clear_line(&p)
        };
        s += &format!("  {} : {body}\n", cell.name());
    }
    s
}

type Pool<'a> = Vec<(&'a Cell, &'a PairOut)>;

fn report_pooled(res: &[(Cell, Vec<PairOut>)]) -> String {
    let mut s = String::from("== pooled over the violating cells (closest approach 0 and 2 NM), by one factor at a time ==\n");
    let pool: Pool<'_> = res
        .iter()
        .filter(|(c, _)| c.cpa_nm * NM_M < 9260.0)
        .flat_map(|(c, v)| v.iter().map(move |x| (c, x)))
        .collect();
    type Pred = fn(&Cell) -> bool;
    let factors: [(&str, Pred); 11] = [
        ("settled", |c| !c.new),
        ("new", |c| c.new),
        ("same_radar", |c| !c.diff),
        ("diff_radars", |c| c.diff),
        ("radar_only_pair", |c| c.src == 0),
        ("adsb_pair", |c| c.src == 1),
        ("radar_vs_adsb", |c| c.src == 2),
        ("angle30", |c| c.angle == 30.0),
        ("angle90", |c| c.angle == 90.0),
        ("angle180", |c| c.angle == 180.0),
        ("settled_same_radar", |c| !c.new && !c.diff),
    ];
    for (name, f) in factors {
        let p: Vec<&PairOut> = pool.iter().filter(|(c, _)| f(c)).map(|x| x.1).collect();
        s += &format!("  {name:<20} {}\n", violation_line(&p));
    }
    s += &format!(
        "  settled_diff_radars  {}\n  new_same_radar       {}\n  new_diff_radars      {}\n",
        violation_line(&sub(&pool, |c| !c.new && c.diff)),
        violation_line(&sub(&pool, |c| c.new && !c.diff)),
        violation_line(&sub(&pool, |c| c.new && c.diff))
    );
    s
}

fn sub<'a>(pool: &Pool<'a>, f: fn(&Cell) -> bool) -> Vec<&'a PairOut> {
    pool.iter().filter(|(c, _)| f(c)).map(|x| x.1).collect()
}

fn report_meta(res: &[(Cell, Vec<PairOut>)]) -> String {
    let all: Vec<&PairOut> = res.iter().flat_map(|(_, v)| v.iter()).collect();
    let age = |new: bool| -> Vec<f64> {
        res.iter()
            .filter(|(c, _)| c.new == new)
            .flat_map(|(_, v)| v.iter().map(|x| x.age_at_window))
            .filter(|a| a.is_finite())
            .collect()
    };
    let never = all.iter().filter(|x| x.age_at_window.is_infinite()).count();
    format!(
        "== pairs and track ages ==\n  pairs={} self_alerts={} other_alerts={} never_tracked_both={never} reference_started_after_window_start={}\n  track age at the start of the last 120 s, s: settled p5/p50/p95={}/{}/{}  new p5/p50/p95={}/{}/{}\n",
        all.len(),
        all.iter().map(|x| x.self_alerts).sum::<u64>(),
        all.iter().map(|x| x.other_alerts).sum::<u64>(),
        all.iter().filter(|x| x.ref_clipped).count(),
        show_q(&age(false), 0.05, false),
        show_q(&age(false), 0.5, false),
        show_q(&age(false), 0.95, false),
        show_q(&age(true), 0.05, false),
        show_q(&age(true), 0.5, false),
        show_q(&age(true), 0.95, false)
    )
}

// REQ: OA-TRK-445
#[test]
fn alert_outcome_table() {
    let mut res = Vec::new();
    for (ci, cell) in all_cells().into_iter().enumerate() {
        let mut pairs = Vec::new();
        for k in 0..PAIRS_PER_CELL {
            let seed = 1_000 * (ci as u64 + 1) + k;
            pairs.push(run_pair(&cell, seed).unwrap_or_else(|e| panic!("{}: {e}", cell.name())));
        }
        assert_eq!(pairs.len() as u64, PAIRS_PER_CELL, "{}", cell.name());
        res.push((cell, pairs));
    }
    println!("######## round 4: conflict alert outcome ########");
    println!(
        "settings: look-ahead 120 s, hysteresis 3 s, minimum 9,260 m and 1,000 ft, radius cap 20 km, cycle every 1 s, {PAIRS_PER_CELL} pairs per cell, {} cells",
        res.len()
    );
    println!("{}", report_meta(&res));
    println!("{}", report_cells(&res));
    println!("{}", report_pooled(&res));
    // The safety outcome. These worlds are easy ones (level, straight, one offset), so a violation
    // the true states warn of must be warned of on the real tracks too, and not much later.
    let violating: Vec<&PairOut> = res
        .iter()
        .filter(|(c, _)| c.cpa_nm * NM_M < 9260.0)
        .flat_map(|(_, v)| v.iter())
        .collect();
    assert_eq!(violating.len(), 1_440);
    assert!(violating.iter().all(|x| ref_lead(x).is_some()));
    assert!(violating.iter().all(|x| real_lead(x).is_some()));
    let worst = diffs(&violating).into_iter().fold(0.0, f64::min);
    println!("worst single pair, real lead less reference lead: {worst:.0} s");
    assert!(
        worst >= -LATE_S,
        "an alert came {worst:.0} s after the reference"
    );
}

/// The same worlds with every radar's bias drawn from twice the registration prior, and with the
/// first radar fixed at 300 m (beyond the gate of the prior, so it takes references only through
/// the widening) and the others drawn from the prior: reported, not bound, to show how the alert
/// degrades when the radars are worse aligned than the prior says.
// REQ: OA-TRK-445
#[test]
fn alert_outcome_at_twice_the_prior_and_with_a_300_m_radar_is_reported() {
    for (name, scale, first) in [
        ("twice the prior", 2.0, None),
        ("one radar 300 m off", 1.0, Some((300.0, 0.0))),
    ] {
        let mut res = Vec::new();
        for (ci, cell) in all_cells().into_iter().enumerate() {
            let mut pairs = Vec::new();
            for k in 0..PAIRS_PER_CELL {
                let seed = 1_000 * (ci as u64 + 1) + k;
                let g = make_geo(seed, &cell);
                pairs.push(
                    run_geo_scaled(&g, &cell.scn(), cell.diff, seed, scale, first)
                        .unwrap_or_else(|e| panic!("{}: {e}", cell.name())),
                );
            }
            assert_eq!(pairs.len() as u64, PAIRS_PER_CELL, "{}", cell.name());
            res.push((cell, pairs));
        }
        let violating: Vec<&PairOut> = res
            .iter()
            .filter(|(c, _)| c.cpa_nm * NM_M < 9260.0)
            .flat_map(|(_, v)| v.iter())
            .collect();
        assert_eq!(violating.len(), 1_440);
        let missed = violating.iter().filter(|x| real_lead(x).is_none()).count();
        let diff = diffs(&violating);
        let worst = diff.iter().copied().fold(0.0, f64::min);
        let late = diff.iter().filter(|&&x| x < -LATE_S).count();
        println!(
            "at {name}: {} violating pairs, {missed} with no alert on the real tracks, worst single pair {worst:.0} s against the reference, {late} later than {LATE_S:.0} s",
            violating.len()
        );
    }
}
