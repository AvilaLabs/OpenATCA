//! The birth join (OA-TRK-435): a candidate of one radar joins a young track of another radar when
//! the evidence is that they are one aircraft. On by default; [`fusion_set_birth_join`] turns it
//! off.
//!
//! At start-up every radar that sees a lone aircraft makes a track of its own, and the ambiguity
//! hold then starves them of plots. A candidate that is about to be confirmed joins the young
//! track of another radar instead, but only with positive evidence, all of it:
//!
//! 1. every track inside the chi-square gate [`JOIN_CHI2`] of the candidate's position (the
//!    radars' bias variances added: the prior, or the larger of the registered and prior
//!    variances) is of a different radar and agrees with every other track inside the gate;
//! 2. no radar had two plots inside that gate around the candidate in one of the last
//!    [`JOIN_FORMATION_SCANS`] scans (a radar that sees two objects there sees two aircraft);
//! 3. the candidate and every track inside have a Mode C altitude within the candidate gate's
//!    slack plus the climb allowed over a scan;
//! 4. the candidate's last two plots and each track's current run carry one discrete Mode 3/A
//!    code (not 1200, not any code ending in 00), and no other live track within
//!    [`JOIN_DUP_RADIUS_M`], and no other candidate of the radar nearby, holds that code.
//!
//! A code alone is never enough: it is necessary. A joined track is watched for
//! [`JOIN_UNDO_NS`]; if the radar-split detector flags it, a later code is another discrete code,
//! or a later altitude is off the track's by more than the slack, the join is undone: the plots of
//! the joined radar are left free of the track (as [`fusion_set_radar_split`] does with
//! `free_plots`), so that radar's own candidate forms again. The track is not rolled back; its
//! filter keeps what the joined plots gave it and the other radar's plots correct it.

use super::*;

use crate::fusion_params::{
    JOINS_MAX, JOIN_AGE_NS, JOIN_CHI2, JOIN_CODE_RUN, JOIN_DUP_RADIUS_M, JOIN_FORMATION_SCANS,
    JOIN_PLOTS_MAX, JOIN_UNDO_NS, REG_PRIOR_SIGMA_AZ_DEG, REG_PRIOR_SIGMA_RANGE_M,
};

/// Metres per 1e-7 degree of latitude.
const M_PER_E7: f64 = 0.011_119_5;

/// One watched join. Plain data; A7.2: cold.
#[derive(Debug, Clone, Copy)]
pub(super) struct JoinRec {
    pub(super) key: u32,
    /// The radar whose candidate joined.
    pub(super) radar: u16,
    pub(super) at_ns: i64,
    pub(super) code: u16,
    pub(super) undone: bool,
}

/// A plot kept for the formation test.
#[derive(Debug, Clone, Copy)]
pub(super) struct JoinPlot {
    pub(super) t_ns: i64,
    pub(super) lat_e7: i32,
    pub(super) lon_e7: i32,
    pub(super) radar: u16,
}

/// The birth join's tables. Empty until the first radar plot (joins) or the first radar plot of a
/// bucket (plots), so a run with no radar plots allocates nothing for them.
pub(super) struct JoinState {
    pub(super) joins: Vec<JoinRec>,
    pub(super) plots: Vec<JoinPlot>,
    /// The place the next plot goes to once the ring is full.
    pub(super) next: usize,
    /// The newest time of a plot the ring has overwritten.
    pub(super) lost_until_ns: i64,
}

impl JoinState {
    fn reserve_plots(&mut self) {
        if self.plots.capacity() == 0 {
            self.plots.reserve_exact(JOIN_PLOTS_MAX);
        }
    }

    fn reserve_joins(&mut self) {
        if self.joins.capacity() == 0 {
            self.joins.reserve_exact(JOINS_MAX);
        }
    }

    /// The watch table's reserved capacity (a test reads it to see it never grows).
    #[cfg(test)]
    pub(super) fn joins_capacity(&self) -> usize {
        self.joins.capacity()
    }
}

pub(super) fn join_state_new() -> JoinState {
    JoinState {
        joins: Vec::new(),
        plots: Vec::new(),
        next: 0,
        lost_until_ns: i64::MIN,
    }
}

/// Bytes the join's tables reserve (zero with it off).
pub fn fusion_birth_join_bytes(f: &Fusion) -> usize {
    f.birth_join.as_ref().map_or(0, |j| {
        j.joins.capacity() * core::mem::size_of::<JoinRec>()
            + j.plots.capacity() * core::mem::size_of::<JoinPlot>()
    })
}

/// Turns the birth join on or off (it starts on). Off, the tables are dropped and the fusion is as
/// it was without it; every call starts new, empty tables, which reserve their memory at the first
/// radar plot.
pub fn fusion_set_birth_join(f: &mut Fusion, on: bool) {
    f.birth_join = on.then(join_state_new);
    f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
}

/// Reserves the join's tables now, as the first radar plot would, so a caller that counts
/// allocations after set-up finds none in its window. Does nothing with the join off or reserved.
pub fn fusion_reserve_birth_join(f: &mut Fusion) {
    if let Some(st) = f.birth_join.as_mut() {
        st.reserve_plots();
        st.reserve_joins();
    }
    f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
}

/// Why a candidate did not join (the first test it failed, in this order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JoinBlock {
    /// No young track of another radar inside the gate.
    None,
    /// Tracks inside the gate disagree with each other or are of one radar.
    Disagree,
    /// A radar had two plots inside the gate in one scan.
    Formation,
    /// An altitude is missing or too far apart.
    Altitude,
    /// The candidate and a track carry different codes.
    CodeDiffers,
    /// No stable discrete code on one side.
    NoCode,
    /// The code is held by another track or candidate.
    CodeShared,
    /// The plot ring no longer covers the test's window, or the table is full.
    Blind,
}

/// East and north offset, metres, of `(lat, lon)` from `(lat0, lon0)`, in e7 degrees.
pub(super) fn offset_m(lat0: i32, lon0: i32, lat: i32, lon: i32) -> (f64, f64) {
    let n = f64::from(lat) - f64::from(lat0);
    let e = f64::from(lon) - f64::from(lon0);
    let k = oa_math::cos((f64::from(lat0) * 1e-7).to_radians());
    (e * M_PER_E7 * k, n * M_PER_E7)
}

/// The chi-square of the offset `d` (east, north) against two covariances `[ee, en, nn]` and an
/// isotropic bias variance; infinite for a covariance that is not positive definite.
pub(super) fn chi2(d: (f64, f64), a: [f32; 3], b: [f32; 3], bias: f64) -> f64 {
    let see = f64::from(a[0]) + f64::from(b[0]) + bias;
    let sen = f64::from(a[1]) + f64::from(b[1]);
    let snn = f64::from(a[2]) + f64::from(b[2]) + bias;
    let det = see * snn - sen * sen;
    if det.is_nan() || det <= 0.0 {
        return f64::INFINITY;
    }
    (d.0 * d.0 * snn - 2.0 * d.0 * d.1 * sen + d.1 * d.1 * see) / det
}

/// A radar's bias variance at `range_m`: the prior, or the larger of the registered and prior
/// variances once ten residuals are in.
pub(super) fn bias_var(f: &Fusion, radar: usize, range_m: f64) -> f64 {
    let (pr, pa) = (
        REG_PRIOR_SIGMA_RANGE_M * REG_PRIOR_SIGMA_RANGE_M,
        REG_PRIOR_SIGMA_AZ_DEG * REG_PRIOR_SIGMA_AZ_DEG,
    );
    let (vr, va) = match f.reg.get(radar) {
        Some(r) if f.cfg.registration && r.used >= 10 => {
            (r.var_range_m2.max(pr), r.var_az_deg2.max(pa))
        }
        _ => (pr, pa),
    };
    let across = range_m * va.max(0.0).sqrt().to_radians();
    vr + across * across
}

/// Ground range of a point from a radar's site, metres.
pub(super) fn range_from(site: &RadarSite, lat_e7: i32, lon_e7: i32) -> f64 {
    let n = (f64::from(lat_e7) * 1e-7 - site.lat_deg) * 111_195.0;
    let e = (f64::from(lon_e7) * 1e-7 - site.lon_deg)
        * 111_195.0
        * oa_math::cos(site.lat_deg.to_radians());
    oa_math::hypot(n, e)
}

/// A young track inside the gate of a candidate.
pub(super) struct Inside {
    pub(super) key: u32,
    pub(super) born_ns: i64,
    pub(super) radar: usize,
    pub(super) row: OutRow,
}

/// Records the plots of one bucket of `radar` for the formation test (their positions only).
pub(super) fn join_note_plots(f: &mut Fusion, radar: usize, plots: &[RadarPlot]) {
    if f.birth_join.is_none() {
        return;
    }
    let (Some(&g), Some(&s)) = (f.geoms.get(radar), f.sites.get(radar)) else {
        return;
    };
    let r16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let Some(st) = f.birth_join.as_mut() else {
        return;
    };
    if !plots.is_empty() {
        st.reserve_plots();
    }
    for p in plots {
        let Ok(c) = plot_convert(&g, &s, p, &NO_BIAS, None, NO_ADDR) else {
            continue;
        };
        let rec = JoinPlot {
            t_ns: p.time_ns,
            lat_e7: c.m.lat_e7,
            lon_e7: c.m.lon_e7,
            radar: r16,
        };
        if st.plots.len() < JOIN_PLOTS_MAX {
            st.plots.push(rec);
        } else if let Some(slot) = st.plots.get_mut(st.next) {
            st.lost_until_ns = st.lost_until_ns.max(slot.t_ns);
            *slot = rec;
            st.next = (st.next + 1) % JOIN_PLOTS_MAX;
        }
    }
}

/// The track `c` of `radar` would join, or why none. The candidate must be anonymous.
pub(super) fn find_twin(f: &Fusion, radar: usize, c: &Cand) -> (Option<u32>, JoinBlock) {
    let n = usize::from(c.n);
    let (Some(st), Some(m), Some(site)) = (
        f.birth_join.as_ref(),
        n.checked_sub(1).and_then(|i| c.meas.get(i)),
        f.sites.get(radar),
    ) else {
        return (None, JoinBlock::None);
    };
    let t = m.toa_ns;
    let own_bias = bias_var(f, radar, range_from(site, m.lat_e7, m.lon_e7));
    let mut inside: Vec<Inside> = Vec::new();
    for rec in f
        .tracks
        .iter()
        .rev()
        .take_while(|r| t.saturating_sub(r.confirm_ns) <= 2 * JOIN_AGE_NS)
    {
        let other = usize::from(rec.radar);
        if t.saturating_sub(rec.confirm_ns) > JOIN_AGE_NS
            || other == radar
            || !tracker_has_key(&f.tracker, rec.key)
            || st
                .joins
                .iter()
                .any(|j| j.key == rec.key && usize::from(j.radar) == radar)
        {
            continue;
        }
        let Ok((row, _, _)) = tracker_predict_checked(&f.tracker, rec.key, t) else {
            continue;
        };
        let bias = own_bias
            + f.sites.get(other).map_or(own_bias, |s| {
                bias_var(f, other, range_from(s, m.lat_e7, m.lon_e7))
            });
        let d = offset_m(row.lat_e7, row.lon_e7, m.lat_e7, m.lon_e7);
        if chi2(d, row.pos_cov_m2, m.pos_cov_m2, bias) <= JOIN_CHI2 {
            inside.push(Inside {
                key: rec.key,
                born_ns: rec.confirm_ns,
                radar: other,
                row,
            });
        }
    }
    if inside.is_empty() {
        return (None, JoinBlock::None);
    }
    if let Some(block) = agree_block(f, &inside, site, m) {
        return (None, block);
    }
    if let Some(block) = formation_block(f, st, radar, &inside, m) {
        return (None, block);
    }
    if let Some(block) = altitude_block(f, &inside, m) {
        return (None, block);
    }
    let code = match n.checked_sub(2).and_then(|i| c.meas.get(i)) {
        Some(prev) if prev.ident == m.ident && m.ident != NO_IDENT && code_is_discrete(m.ident) => {
            m.ident
        }
        _ => return (None, JoinBlock::NoCode),
    };
    if let Some(block) = code_block(f, radar, c, &inside, m, code) {
        return (None, block);
    }
    (
        inside.iter().min_by_key(|x| x.born_ns).map(|x| x.key),
        JoinBlock::None,
    )
}

/// Tracks inside the gate must be of different radars and agree with each other at [`JOIN_CHI2`].
pub(super) fn agree_block(
    f: &Fusion,
    inside: &[Inside],
    site: &RadarSite,
    m: &Measurement,
) -> Option<JoinBlock> {
    for (i, a) in inside.iter().enumerate() {
        for b in inside.iter().skip(i + 1) {
            if a.radar == b.radar {
                return Some(JoinBlock::Disagree);
            }
            let bias = bias_var(f, a.radar, range_from(site, m.lat_e7, m.lon_e7))
                + bias_var(f, b.radar, range_from(site, m.lat_e7, m.lon_e7));
            let d = offset_m(a.row.lat_e7, a.row.lon_e7, b.row.lat_e7, b.row.lon_e7);
            if chi2(d, a.row.pos_cov_m2, b.row.pos_cov_m2, bias) > JOIN_CHI2 {
                return Some(JoinBlock::Disagree);
            }
        }
    }
    None
}

/// A radar (the candidate's or a track's) with two plots inside the gate radius around the
/// candidate in one of the last scans sees two objects there.
pub(super) fn formation_block(
    f: &Fusion,
    st: &JoinState,
    radar: usize,
    inside: &[Inside],
    m: &Measurement,
) -> Option<JoinBlock> {
    let mut radars = [usize::MAX; 8];
    let mut n = 0usize;
    for r in core::iter::once(radar).chain(inside.iter().map(|x| x.radar)) {
        if !radars.iter().take(n).any(|&x| x == r) {
            if let Some(slot) = radars.get_mut(n) {
                *slot = r;
                n += 1;
            }
        }
    }
    for &r in radars.iter().take(n) {
        let site = f.sites.get(r)?;
        let var = (f64::from(m.pos_cov_m2[0]) + f64::from(m.pos_cov_m2[2])) / 2.0
            + bias_var(f, r, range_from(site, m.lat_e7, m.lon_e7));
        let reach = (JOIN_CHI2 * var).sqrt();
        let from = m
            .toa_ns
            .saturating_sub(JOIN_FORMATION_SCANS * site.period_ns);
        if from <= st.lost_until_ns {
            return Some(JoinBlock::Blind);
        }
        let period = site.period_ns.max(1);
        let mut scans: Vec<(i64, u32)> = Vec::new();
        for p in st
            .plots
            .iter()
            .filter(|p| usize::from(p.radar) == r && p.t_ns >= from && p.t_ns <= m.toa_ns)
        {
            let (e, nn) = offset_m(m.lat_e7, m.lon_e7, p.lat_e7, p.lon_e7);
            if oa_math::hypot(e, nn) > reach {
                continue;
            }
            let scan = p.t_ns.div_euclid(period);
            match scans.iter_mut().find(|s| s.0 == scan) {
                Some(s) => {
                    s.1 += 1;
                    if s.1 >= 2 {
                        return Some(JoinBlock::Formation);
                    }
                }
                None => scans.push((scan, 1)),
            }
        }
    }
    None
}

/// Both altitudes valid and within the candidate gate's slack plus the climb allowed over a scan
/// of the track's radar.
pub(super) fn altitude_block(f: &Fusion, inside: &[Inside], m: &Measurement) -> Option<JoinBlock> {
    for x in inside {
        let climb = f
            .sites
            .get(x.radar)
            .map_or(0.0, |s| CAND_MAX_VRATE_FPS * s.period_ns as f64 * 1e-9);
        if m.alt_ft == NONE_I32
            || x.row.flags & O_HAS_ALT == 0
            || (f64::from(x.row.alt_ft) - f64::from(m.alt_ft)).abs() > CAND_ALT_SLACK_FT + climb
        {
            return Some(JoinBlock::Altitude);
        }
    }
    None
}

/// The code evidence: each track inside carries `code` (a run of [`JOIN_CODE_RUN`] plots), and
/// nothing else near holds it.
pub(super) fn code_block(
    f: &Fusion,
    radar: usize,
    c: &Cand,
    inside: &[Inside],
    m: &Measurement,
    code: u16,
) -> Option<JoinBlock> {
    for x in inside {
        let rec = f.codes.get(&x.key);
        match rec.and_then(|r| r.agreed_code(JOIN_CODE_RUN)) {
            Some(tc) if tc == code => {}
            Some(_) => return Some(JoinBlock::CodeDiffers),
            None if rec
                .and_then(TrackCodes::any_code)
                .is_some_and(|tc| tc != code) =>
            {
                return Some(JoinBlock::CodeDiffers)
            }
            None => return Some(JoinBlock::NoCode),
        }
    }
    let near = |lat: i32, lon: i32| {
        let (e, n) = offset_m(m.lat_e7, m.lon_e7, lat, lon);
        oa_math::hypot(e, n) <= JOIN_DUP_RADIUS_M
    };
    for (&k, rec) in f.codes.iter() {
        if rec.any_code() != Some(code)
            || inside.iter().any(|x| x.key == k)
            || !tracker_has_key(&f.tracker, k)
        {
            continue;
        }
        let held_near = tracker_predict_checked(&f.tracker, k, m.toa_ns)
            .map_or(true, |(row, _, _)| near(row.lat_e7, row.lon_e7));
        if held_near {
            return Some(JoinBlock::CodeShared);
        }
    }
    for c2 in &f.cands {
        let Some(m2) =
            c2.n.checked_sub(1)
                .and_then(|i| c2.meas.get(usize::from(i)))
        else {
            continue;
        };
        let same = c2.meas.first().zip(c.meas.first()).is_some_and(|(a, b)| {
            a.toa_ns == b.toa_ns && a.lat_e7 == b.lat_e7 && a.lon_e7 == b.lon_e7
        });
        if !same && usize::from(c2.radar) == radar && m2.ident == code && near(m2.lat_e7, m2.lon_e7)
        {
            return Some(JoinBlock::CodeShared);
        }
    }
    None
}

/// Counts why a candidate did not join.
pub(super) fn count_block(f: &mut Fusion, block: JoinBlock) {
    let s = &mut f.stats;
    let field = match block {
        JoinBlock::None => &mut s.join_blocked_none,
        JoinBlock::Disagree => &mut s.join_blocked_disagree,
        JoinBlock::Formation => &mut s.join_blocked_formation,
        JoinBlock::Altitude => &mut s.join_blocked_altitude,
        JoinBlock::CodeDiffers => &mut s.join_blocked_code_differs,
        JoinBlock::NoCode => &mut s.join_blocked_no_code,
        JoinBlock::CodeShared => &mut s.join_blocked_code_shared,
        JoinBlock::Blind => &mut s.join_blocked_blind,
    };
    *field = field.saturating_add(1);
}

/// Records a join of the candidate's radar to `key` at `at_ns`, and keeps the table to what is
/// still watched. A full table refuses the record (the join has been made; it is not watched).
pub(super) fn join_record(f: &mut Fusion, key: u32, radar: usize, at_ns: i64, code: u16) {
    f.stats.join_made = f.stats.join_made.saturating_add(1);
    let Some(st) = f.birth_join.as_mut() else {
        return;
    };
    st.reserve_joins();
    st.joins
        .retain(|j| at_ns.saturating_sub(j.at_ns) <= 2 * JOIN_UNDO_NS);
    if st.joins.len() >= JOINS_MAX {
        f.stats.join_table_full = f.stats.join_table_full.saturating_add(1);
        return;
    }
    st.joins.push(JoinRec {
        key,
        radar: u16::try_from(radar).unwrap_or(u16::MAX),
        at_ns,
        code,
        undone: false,
    });
}

/// Whether the plots of `radar` are left free of the track `key`: its join was undone.
pub(super) fn join_frees(f: &Fusion, key: u32, radar: usize) -> bool {
    f.birth_join.as_ref().is_some_and(|st| {
        st.joins
            .iter()
            .any(|j| j.undone && j.key == key && usize::from(j.radar) == radar)
    })
}

/// Looks at a plot about to be applied to `key`: within [`JOIN_UNDO_NS`] of a join, a plot of the
/// joined radar that carries another discrete code or an altitude off the track's undoes it.
pub(super) fn join_watch_plot(
    f: &mut Fusion,
    key: u32,
    radar: usize,
    p: &RadarPlot,
    m: &Measurement,
) {
    let Some(st) = f.birth_join.as_ref() else {
        return;
    };
    let Some(i) = st.joins.iter().position(|j| {
        !j.undone
            && j.key == key
            && usize::from(j.radar) == radar
            && p.time_ns.saturating_sub(j.at_ns) <= JOIN_UNDO_NS
    }) else {
        return;
    };
    let code = st.joins.get(i).map_or(0, |j| j.code);
    let code_apart = p.mode_a != NONE_CODE && code_is_discrete(p.mode_a) && p.mode_a != code;
    let alt_apart = m.alt_ft != NONE_I32
        && tracker_predict_checked(&f.tracker, key, p.time_ns).is_ok_and(|(row, _, _)| {
            row.flags & O_HAS_ALT != 0
                && (f64::from(row.alt_ft) - f64::from(m.alt_ft)).abs() > CAND_ALT_SLACK_FT
        });
    if code_apart {
        join_undo(f, i, true);
    } else if alt_apart {
        join_undo(f, i, false);
    }
}

/// Looks at the radars-split flag of every watched join of `key` after a plot of it was applied.
pub(super) fn join_watch_split(f: &mut Fusion, key: u32, t_ns: i64) {
    let flagged = f
        .split
        .as_ref()
        .and_then(|s| s.table.get(&key))
        .is_some_and(TrackSplit::is_active);
    if !flagged {
        return;
    }
    let Some(st) = f.birth_join.as_ref() else {
        return;
    };
    let hits: Vec<usize> = st
        .joins
        .iter()
        .enumerate()
        .filter(|(_, j)| !j.undone && j.key == key && t_ns.saturating_sub(j.at_ns) <= JOIN_UNDO_NS)
        .map(|(i, _)| i)
        .collect();
    for i in hits {
        f.stats.join_undone_split = f.stats.join_undone_split.saturating_add(1);
        if let Some(j) = f.birth_join.as_mut().and_then(|s| s.joins.get_mut(i)) {
            j.undone = true;
        }
    }
}

fn join_undo(f: &mut Fusion, i: usize, code: bool) {
    if let Some(j) = f.birth_join.as_mut().and_then(|s| s.joins.get_mut(i)) {
        j.undone = true;
    }
    let field = if code {
        &mut f.stats.join_undone_code
    } else {
        &mut f.stats.join_undone_altitude
    };
    *field = field.saturating_add(1);
}
