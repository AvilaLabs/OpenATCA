//! The state of conflict alert: the tables, all allocated when it is made. Core (pure).

use alloc::vec::Vec;
use oa_geo::aeqd::Frame;

use crate::grid::{grid_tables, M_PER_DEG_LOW};
use crate::solve::{
    MAX_ABS_VRATE_FPS, MAX_ALT_FT, MAX_COORD_M, MAX_LOOK_AHEAD_S, MAX_RADIUS_M, MAX_REL_SPEED_MPS,
};
use crate::types::{
    Alert, AlertLog, Area, CaConfig, CaTrack, CycleStats, EventLog, Volume, COAST_V_ALLOWANCE_FT,
    F_R95_CLAMPED, MAX_ABS_ALT_FT, MAX_VOLUMES,
};
use crate::volume::volume_maxima;

// Checkpoint allocation belongs to the offline caller; no live update invokes this helper.
fn checkpoint_vec<T: Clone>(source: &[T], capacity: usize) -> Option<Vec<T>> {
    if source.len() > capacity {
        return None;
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(capacity).ok()?;
    copy.extend_from_slice(source);
    Some(copy)
}

/// One pair inside the grid's reach, ordered by flat separation then by track numbers (tracks
/// are in address order, so ties break by address): the order of the candidate table that keeps
/// the nearest. The order of evaluation is the cycle's own (`time_to_reach` first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cand {
    /// Squared flat-earth separation, whole square metres.
    pub(crate) d2: u64,
    pub(crate) i: u32,
    pub(crate) j: u32,
}
// Budget: one per pair inside the grid's reach, sorted every cycle.
const _: () = assert!(core::mem::size_of::<Cand>() == 16);

/// A track's altitude at the last cycle, to see it lost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AltRec {
    pub(crate) addr: u32,
    /// NaN when the track had none.
    pub(crate) alt_ft: f32,
}
// Budget: one per live track, merged every cycle.
const _: () = assert!(core::mem::size_of::<AltRec>() == 8);

/// Conflict alert of one facility. A subsystem (D5): fields private to the crate, interface the
/// free functions. Rows are one array of structs sorted by address each cycle: every evaluation
/// reads the whole row, so columns would only split it (A3 exception, as `oa-encounter`).
// A7.2: cold struct (one per run), size guard waived
#[derive(Debug)]
pub struct CaState {
    pub(crate) cfg: CaConfig,
    pub(crate) look_ahead_s: f64,
    pub(crate) h_max_m: f64,
    pub(crate) v_max_ft: f64,
    pub(crate) band_deg: f64,
    pub(crate) lon_cells: Vec<u32>,
    pub(crate) first_cell: Vec<u32>,
    pub(crate) cos_edge: Vec<f64>,
    pub(crate) scratch: Vec<CaTrack>,
    pub(crate) obs: Vec<CaTrack>,
    pub(crate) cos_lat: Vec<f64>,
    /// Absolute tangent of each track's latitude, or 0 where the cycle's largest radius makes the
    /// flat test valid anyway (infinite at a pole).
    pub(crate) tan_lat: Vec<f64>,
    /// Unit vector of each track's position, NaN until a pair needs it.
    pub(crate) unit: Vec<[f64; 3]>,
    pub(crate) speed: Vec<f64>,
    /// Azimuthal frame of each track, made at its first evaluation in the cycle (`None` before).
    pub(crate) frames: Vec<Option<Frame>>,
    /// The true velocity of each track converted at its own frame's origin: `None` before a pair
    /// needs it, then the conversion's result (it is a function of the track alone).
    pub(crate) origin_vel: Vec<Option<Option<(f64, f64)>>>,
    pub(crate) keys: Vec<u64>,
    pub(crate) cands: Vec<Cand>,
    /// The candidates with their evaluation-order key, for one sort (`sort_for_evaluation`).
    pub(crate) sort_keys: Vec<(f64, Cand)>,
    /// The most candidates `sort_keys` holds, the capacity it was reserved with.
    pub(crate) sort_keys_max: usize,
    pub(crate) open: Vec<Alert>,
    pub(crate) alt_prev: Vec<AltRec>,
    pub(crate) alt_next: Vec<AltRec>,
    pub(crate) last_ns: i64,
    pub(crate) started: bool,
    pub(crate) totals: CycleStats,
    /// Rows lost before reaching the next cycle, told by the caller.
    pub(crate) lost_input: u64,
    pub(crate) lost_input_overflow: bool,
    /// Scratch measurement (not for merge): why each alert opened.
    pub(crate) why_on: bool,
    pub(crate) why: Vec<WhyRec>,
    pub(crate) why_alt: [bool; 5],
    pub(crate) why_watch: Vec<(u32, u32)>,
}

/// Scratch measurement: the two tracks of an alert at its first cycle, and whether the pair would
/// have alerted then under unknown-rate bounds of 2,000, 3,000, 4,000, 6,000 and 8,000 ft/min.
#[derive(Debug, Clone, Copy)]
pub struct WhyRec {
    pub a: CaTrack,
    pub b: CaTrack,
    pub start_ns: i64,
    pub would: [bool; 5],
}

/// Turns the scratch measurement on.
pub fn ca_why_enable(st: &mut CaState, watch: &[(u32, u32)]) {
    st.why_on = true;
    st.why_watch = watch.to_vec();
}

/// Takes the records made since the last call.
pub fn ca_why_take(st: &mut CaState) -> Vec<WhyRec> {
    core::mem::take(&mut st.why)
}

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn ca_checkpoint(state: &CaState) -> Option<CaState> {
    Some(CaState {
        cfg: state.cfg,
        look_ahead_s: state.look_ahead_s,
        h_max_m: state.h_max_m,
        v_max_ft: state.v_max_ft,
        band_deg: state.band_deg,
        lon_cells: checkpoint_vec(&state.lon_cells, state.lon_cells.len())?,
        first_cell: checkpoint_vec(&state.first_cell, state.first_cell.len())?,
        cos_edge: checkpoint_vec(&state.cos_edge, state.cos_edge.len())?,
        scratch: checkpoint_vec(&state.scratch, state.cfg.max_tracks)?,
        obs: checkpoint_vec(&state.obs, state.cfg.max_tracks)?,
        cos_lat: checkpoint_vec(&state.cos_lat, state.cfg.max_tracks)?,
        tan_lat: checkpoint_vec(&state.tan_lat, state.cfg.max_tracks)?,
        unit: checkpoint_vec(&state.unit, state.cfg.max_tracks)?,
        speed: checkpoint_vec(&state.speed, state.cfg.max_tracks)?,
        frames: checkpoint_vec(&state.frames, state.cfg.max_tracks)?,
        origin_vel: checkpoint_vec(&state.origin_vel, state.cfg.max_tracks)?,
        keys: checkpoint_vec(&state.keys, state.cfg.max_tracks)?,
        cands: checkpoint_vec(&state.cands, state.cfg.max_candidates)?,
        sort_keys: checkpoint_vec(&state.sort_keys, state.sort_keys_max)?,
        sort_keys_max: state.sort_keys_max,
        open: checkpoint_vec(&state.open, state.cfg.max_open)?,
        alt_prev: checkpoint_vec(&state.alt_prev, state.cfg.max_tracks)?,
        alt_next: checkpoint_vec(&state.alt_next, state.cfg.max_tracks)?,
        last_ns: state.last_ns,
        started: state.started,
        totals: state.totals,
        lost_input: state.lost_input,
        lost_input_overflow: state.lost_input_overflow,
        why_on: state.why_on,
        why: state.why.clone(),
        why_alt: state.why_alt,
        why_watch: state.why_watch.clone(),
    })
}

const MAX_TRACKS_LIMIT: usize = 1 << 20;
// The key table of the evaluation sort holds at most this many candidates (24 B each, about
// 100 MiB); a cycle with more sorts by the comparator that recomputes the key.
const SORT_KEYS_MAX: usize = 1 << 22;
const MAX_OPEN_LIMIT: usize = 1 << 20;
// Sizing (C2): a cycle finds at most `work_budget` candidate pairs, because the grid scan spends a
// unit of work on each track it meets in a cell before it appends that pair; the regional session
// sizes the table to the smaller of that and every pair of its tracks (8,388,608 pairs of 16 B,
// 128 MiB, at 12,288 tracks), reserved but touched only as pairs are found. 2^27 = 134,217,728
// leaves room for a larger profile without another change; no checked-in profile may reserve more
// than it measured a need for.
const MAX_CANDIDATES_LIMIT: usize = 1 << 27;
/// The largest speed the configuration may allow, metres per second (a bound of the solver).
const MAX_SPEED_LIMIT_MPS: f64 = 1.0e3;
const MAX_VOLUME_H_M: f64 = 1.0e5;
const MAX_VOLUME_V_FT: f64 = 1.0e5;
// Plausibility floors: 0.5 NM is 926 m. They catch unit errors (feet or nautical miles entered as
// metres), not a judgement of what a facility's minima ought to be.
const MIN_VOLUME_H_M: f64 = 926.0;
const MIN_VOLUME_V_FT: f64 = 200.0;
const NS_PER_S: f64 = 1.0e9;

/// The 95 % radius cap of the production alert configurations, metres: the largest the
/// configuration check allows, a tenth of the solver's radius bound. A track's radius above it is
/// held to it and counted (`CycleStats::r95_clamped`). Every production configuration reads this
/// one value; 100 km covers the radii of the real recorded hour but for 55 of 6,266 row-frames
/// (OA-CA-004).
pub const R95_CAP_M: f64 = MAX_RADIUS_M / 10.0;

// The proofs of the solvers (`solve`, proofs module) hold for inputs within the bounds stated
// there. What the configuration check and the row check allow must be inside them, so each proof's
// input assumption is met by the production values: a relative velocity component is at most
// twice the speed limit; a horizontal limit is a volume's plus two radii at the cap; a relative
// altitude is at most twice the altitude limit and a vertical limit a volume's plus both
// allowances for a coasting track.
const _: () = {
    assert!(2.0 * MAX_SPEED_LIMIT_MPS <= MAX_REL_SPEED_MPS);
    assert!(MAX_VOLUME_H_M + 2.0 * R95_CAP_M <= MAX_RADIUS_M);
    assert!(2.0 * MAX_ABS_ALT_FT <= MAX_ALT_FT);
    assert!(MAX_VOLUME_V_FT + 2.0 * COAST_V_ALLOWANCE_FT <= MAX_ALT_FT);
};

fn pos(x: f64) -> bool {
    x.is_finite() && x > 0.0
}

fn check_area(a: &Area) -> Result<(), &'static str> {
    match a {
        Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        } => {
            if *lat_min_e7 >= *lat_max_e7 || *lon_min_e7 >= *lon_max_e7 {
                return Err("volume box empty or reversed");
            }
            if *lat_min_e7 < -900_000_000
                || *lat_max_e7 > 900_000_000
                || *lon_min_e7 < -1_800_000_000
                || *lon_max_e7 > 1_800_000_000
            {
                return Err("volume box off the globe");
            }
            Ok(())
        }
        Area::Polygon(p) => {
            if p.n < 3 || usize::from(p.n) > oa_safety::geom::MAX_VERTICES {
                return Err("volume polygon vertex count");
            }
            Ok(())
        }
    }
}

pub(crate) fn check_volume(v: &Volume) -> Result<(), &'static str> {
    if !(pos(v.h_m) && v.h_m <= MAX_VOLUME_H_M) {
        return Err("volume h_m");
    }
    if v.h_m < MIN_VOLUME_H_M {
        return Err("volume h_m below 0.5 NM");
    }
    if !(pos(v.v_ft) && v.v_ft <= MAX_VOLUME_V_FT) {
        return Err("volume v_ft");
    }
    if v.v_ft < MIN_VOLUME_V_FT {
        return Err("volume v_ft below 200 ft");
    }
    if v.alt_lo_ft > v.alt_hi_ft {
        return Err("volume altitude band reversed");
    }
    check_area(&v.area)
}

/// Refuses a configuration that is out of range; the text names the value. The largest radius
/// the candidate scan can need (look-ahead times twice the largest speed, plus the largest
/// horizontal minimum and two radii) must stay within the solver's bound.
pub fn ca_check(c: &CaConfig) -> Result<(), &'static str> {
    if c.max_tracks == 0 || c.max_tracks > MAX_TRACKS_LIMIT {
        return Err("max_tracks");
    }
    if c.max_open == 0 || c.max_open > MAX_OPEN_LIMIT {
        return Err("max_open");
    }
    if c.max_candidates == 0 || c.max_candidates > MAX_CANDIDATES_LIMIT {
        return Err("max_candidates");
    }
    if c.look_ahead_ns <= 0 || (c.look_ahead_ns as f64) > MAX_LOOK_AHEAD_S * NS_PER_S {
        return Err("look_ahead_ns");
    }
    if c.hysteresis_ns <= 0 {
        return Err("hysteresis_ns");
    }
    if !(c.vrate_bound_fpm >= crate::types::MIN_VRATE_BOUND_FPM
        && c.vrate_bound_fpm < crate::types::MAX_ABS_VRATE_FPM)
    {
        return Err("vrate_bound_fpm");
    }
    if c.work_budget == 0 {
        return Err("work_budget");
    }
    if c.eval_budget == 0 {
        return Err("eval_budget");
    }
    if !(pos(c.max_speed_mps) && c.max_speed_mps <= MAX_SPEED_LIMIT_MPS) {
        return Err("max_speed_mps");
    }
    if !(pos(c.r95_cap_m) && c.r95_cap_m <= R95_CAP_M) {
        return Err("r95_cap_m");
    }
    if !(c.grid_band_m.is_finite() && (1_000.0..=MAX_COORD_M).contains(&c.grid_band_m)) {
        return Err("grid_band_m");
    }
    if c.n_volumes > MAX_VOLUMES {
        return Err("n_volumes");
    }
    check_volume(&c.default_volume)?;
    for v in c.volumes.iter().take(c.n_volumes) {
        check_volume(v)?;
    }
    let (h, _) = volume_maxima(c);
    let reach = c.look_ahead_ns as f64 / NS_PER_S * 2.0 * c.max_speed_mps + h + 2.0 * c.r95_cap_m;
    // 1.02: the cheap test of the grid accepts this much over the radius.
    if reach * 1.02 > MAX_COORD_M {
        return Err("look-ahead reach beyond the solver bound");
    }
    // The vertical solver's bound on the relative rate (the data-sanity rate is 1,000 ft/s).
    if 2.0 * crate::types::MAX_ABS_VRATE_FPM / 60.0 > MAX_ABS_VRATE_FPS {
        return Err("internal: vertical rate bound");
    }
    Ok(())
}

/// An empty vector with room for `n`, or the refusal if the allocator has none (a capacity
/// the machine cannot hold is an error, never an abort).
fn table<T>(n: usize) -> Result<Vec<T>, &'static str> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| "a table's capacity cannot be allocated")?;
    Ok(v)
}

/// The tables [`ca_new`] reserves, for the shell's start-time memory check (every page written
/// once before traffic, so a shortfall shows at start). The shell must not change a table's
/// length or contents through these.
pub struct CaTables<'a> {
    pub scratch: &'a mut Vec<CaTrack>,
    pub obs: &'a mut Vec<CaTrack>,
    pub cos_lat: &'a mut Vec<f64>,
    pub tan_lat: &'a mut Vec<f64>,
    pub unit: &'a mut Vec<[f64; 3]>,
    pub speed: &'a mut Vec<f64>,
    pub frames: &'a mut Vec<Option<Frame>>,
    pub origin_vel: &'a mut Vec<Option<Option<(f64, f64)>>>,
    pub keys: &'a mut Vec<u64>,
    pub cands: &'a mut Vec<Cand>,
    pub sort_keys: &'a mut Vec<(f64, Cand)>,
    pub open: &'a mut Vec<Alert>,
    pub alt_prev: &'a mut Vec<AltRec>,
    pub alt_next: &'a mut Vec<AltRec>,
}

/// Every table [`ca_new`] reserves with `table(..)`.
pub fn ca_tables_mut(st: &mut CaState) -> CaTables<'_> {
    CaTables {
        scratch: &mut st.scratch,
        obs: &mut st.obs,
        cos_lat: &mut st.cos_lat,
        tan_lat: &mut st.tan_lat,
        unit: &mut st.unit,
        speed: &mut st.speed,
        frames: &mut st.frames,
        origin_vel: &mut st.origin_vel,
        keys: &mut st.keys,
        cands: &mut st.cands,
        sort_keys: &mut st.sort_keys,
        open: &mut st.open,
        alt_prev: &mut st.alt_prev,
        alt_next: &mut st.alt_next,
    }
}

/// Conflict alert with every table allocated for `cfg`.
pub fn ca_new(cfg: &CaConfig) -> Result<CaState, &'static str> {
    ca_check(cfg)?;
    let band_deg = cfg.grid_band_m / M_PER_DEG_LOW;
    let (lon_cells, first_cell, cos_edge) = grid_tables(band_deg).ok_or("grid too fine")?;
    let (h_max_m, v_max_ft) = volume_maxima(cfg);
    Ok(CaState {
        cfg: *cfg,
        look_ahead_s: cfg.look_ahead_ns as f64 / NS_PER_S,
        h_max_m,
        v_max_ft,
        band_deg,
        lon_cells,
        first_cell,
        cos_edge,
        scratch: table(cfg.max_tracks)?,
        obs: table(cfg.max_tracks)?,
        cos_lat: table(cfg.max_tracks)?,
        tan_lat: table(cfg.max_tracks)?,
        unit: table(cfg.max_tracks)?,
        speed: table(cfg.max_tracks)?,
        frames: table(cfg.max_tracks)?,
        origin_vel: table(cfg.max_tracks)?,
        keys: table(cfg.max_tracks)?,
        cands: table(cfg.max_candidates)?,
        sort_keys: table(cfg.max_candidates.min(SORT_KEYS_MAX))?,
        sort_keys_max: cfg.max_candidates.min(SORT_KEYS_MAX),
        open: table(cfg.max_open)?,
        alt_prev: table(cfg.max_tracks)?,
        alt_next: table(cfg.max_tracks)?,
        last_ns: i64::MIN,
        started: false,
        totals: CycleStats::default(),
        lost_input: 0,
        lost_input_overflow: false,
        why_on: false,
        why: Vec::new(),
        why_alt: [false; 5],
        why_watch: Vec::new(),
    })
}

/// Read-only views of every buffer of the conflict-alert state, for the memory report of the scale
/// tool. Allocation-free; nothing in the state reads it. A7.2: cold struct (built on demand).
pub struct CaBuffers<'a> {
    pub lon_cells: &'a Vec<u32>,
    pub first_cell: &'a Vec<u32>,
    pub cos_edge: &'a Vec<f64>,
    pub scratch: &'a Vec<CaTrack>,
    pub obs: &'a Vec<CaTrack>,
    pub cos_lat: &'a Vec<f64>,
    pub tan_lat: &'a Vec<f64>,
    pub unit: &'a Vec<[f64; 3]>,
    pub speed: &'a Vec<f64>,
    pub frames: &'a Vec<Option<Frame>>,
    pub keys: &'a Vec<u64>,
    pub cands: &'a Vec<Cand>,
    pub open: &'a Vec<Alert>,
    pub alt_prev: &'a Vec<AltRec>,
    pub alt_next: &'a Vec<AltRec>,
}

/// The buffers of the conflict-alert state, read only.
pub fn ca_buffers(st: &CaState) -> CaBuffers<'_> {
    CaBuffers {
        lon_cells: &st.lon_cells,
        first_cell: &st.first_cell,
        cos_edge: &st.cos_edge,
        scratch: &st.scratch,
        obs: &st.obs,
        cos_lat: &st.cos_lat,
        tan_lat: &st.tan_lat,
        unit: &st.unit,
        speed: &st.speed,
        frames: &st.frames,
        keys: &st.keys,
        cands: &st.cands,
        open: &st.open,
        alt_prev: &st.alt_prev,
        alt_next: &st.alt_next,
    }
}

/// Alerts open now.
pub fn ca_open_len(st: &CaState) -> usize {
    st.open.len()
}

/// The alerts open now, in pair order (addresses).
pub fn ca_open(st: &CaState) -> &[Alert] {
    &st.open
}

/// The addresses, in address order, of the rows the last cycle held to the 95 % radius cap
/// (`CycleStats::r95_clamped` counts them; a row with a radius exactly at the cap is not among
/// them). Empty before a cycle; after a refused cycle it is the last loaded one's, so a caller
/// reads it only when the cycle was not refused.
pub fn ca_clamped(st: &CaState) -> impl Iterator<Item = u32> + '_ {
    st.obs
        .iter()
        .filter(|o| o.flags & F_R95_CLAMPED != 0)
        .map(|o| o.addr)
}

/// Tells conflict alert that `n` rows were lost before they reached it (a table that overflowed, a
/// row that could not be read): the next cycle counts them and does not report running.
pub fn ca_note_lost_input(st: &mut CaState, n: u64) {
    match st.lost_input.checked_add(n) {
        Some(value) => st.lost_input = value,
        None => {
            st.lost_input = u64::MAX;
            st.lost_input_overflow = true;
        }
    }
}

/// The counts of every cycle so far, summed.
pub fn ca_totals(st: &CaState) -> CycleStats {
    st.totals
}

/// A log with room for `capacity` alerts, or the refusal if that much cannot be allocated.
pub fn alert_log_new(capacity: usize) -> Result<AlertLog, &'static str> {
    Ok(AlertLog {
        capacity,
        overflow: 0,
        items: table(capacity)?,
    })
}

/// Removes the alerts, keeping the allocation and the overflow count.
pub fn alert_log_clear(l: &mut AlertLog) {
    l.items.clear();
}

/// A log with room for `capacity` altitude-loss events, or the refusal if that much cannot be
/// allocated.
pub fn event_log_new(capacity: usize) -> Result<EventLog, &'static str> {
    Ok(EventLog {
        capacity,
        overflow: 0,
        items: table(capacity)?,
    })
}

/// Removes the events, keeping the allocation and the overflow count.
pub fn event_log_clear(l: &mut EventLog) {
    l.items.clear();
}

/// Appends an alert, or counts the overflow; true if it was kept.
pub(crate) fn alert_push(l: &mut AlertLog, a: &Alert) -> bool {
    if l.items.len() >= l.capacity {
        l.overflow = l.overflow.saturating_add(1);
        return false;
    }
    l.items.push(*a);
    true
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod checkpoint_tests {
    use super::checkpoint_vec;
    use crate::types::{Area, CaConfig, Volume, MAX_VOLUMES};

    fn config() -> CaConfig {
        let volume = Volume {
            area: Area::Box {
                lat_min_e7: -1,
                lat_max_e7: 1,
                lon_min_e7: -1,
                lon_max_e7: 1,
            },
            alt_lo_ft: -100_000,
            alt_hi_ft: 100_000,
            h_m: 5_000.0,
            v_ft: 300.0,
        };
        CaConfig {
            max_tracks: 4,
            max_open: 3,
            max_candidates: 5,
            look_ahead_ns: 120_000_000_000,
            hysteresis_ns: 5_000_000_000,
            vrate_bound_fpm: 8_000.0,
            work_budget: 100_000,
            eval_budget: 10_000,
            max_speed_mps: 700.0,
            r95_cap_m: crate::R95_CAP_M,
            grid_band_m: 10_000.0,
            default_volume: volume,
            volumes: [volume; MAX_VOLUMES],
            n_volumes: 0,
        }
    }

    // REQ: OA-CA-013
    #[test]
    fn volume_minima_below_the_plausibility_floors_are_refused_and_the_floors_are_accepted() {
        let base = config().default_volume;
        let with = |h_m: f64, v_ft: f64| super::check_volume(&Volume { h_m, v_ft, ..base });
        // Floors: 0.5 NM = 0.5 * 1852 m = 926 m; vertical 200 ft.
        assert_eq!(with(925.9, 300.0), Err("volume h_m below 0.5 NM"));
        assert_eq!(with(1300.0, 199.9), Err("volume v_ft below 200 ft"));
        assert_eq!(with(926.0, 200.0), Ok(()));
        // The existing upper bounds and non-positive refusals keep their own text.
        assert_eq!(with(1.0e5 + 1.0, 300.0), Err("volume h_m"));
        assert_eq!(with(0.0, 300.0), Err("volume h_m"));
        assert_eq!(with(1300.0, 1.0e5 + 1.0), Err("volume v_ft"));
    }

    // REQ: OA-CA-013
    #[test]
    fn the_sort_key_table_is_sized_to_the_candidates_up_to_its_limit() {
        let mut c = config();
        c.max_candidates = 100;
        let small = super::ca_new(&c).expect("small table");
        assert_eq!(small.sort_keys_max, 100);
        assert!(small.sort_keys.capacity() >= 100);
        c.max_candidates = (1 << 22) + 1;
        let big = super::ca_new(&c).expect("limited table");
        assert_eq!(big.sort_keys_max, 1 << 22);
        assert!(big.sort_keys.capacity() >= 1 << 22);
        assert!(big.cands.capacity() > 1 << 22);
    }

    // Mutation: replacing the capacity `>` check with `==`, `<`, or `>=`.
    #[test]
    fn checkpoint_vec_copies_exact_and_spare_capacity_and_refuses_short_capacity() {
        let source = vec![11_u32, 17];
        let exact = checkpoint_vec(&source, source.len()).expect("exact capacity is valid");
        let spare_capacity = source.len() + 1;
        let spare = checkpoint_vec(&source, spare_capacity).expect("spare capacity is valid");

        assert_eq!(exact.as_slice(), source.as_slice());
        assert_eq!(spare.as_slice(), source.as_slice());
        assert!(exact.capacity() >= source.len());
        assert!(spare.capacity() >= spare_capacity);
        assert!(checkpoint_vec(&source, source.len() - 1).is_none());
    }

    #[test]
    fn ca_checkpoint_retains_table_capacities_and_values() {
        let cfg = config();
        let source = super::ca_new(&cfg).expect("fixture configuration is valid");
        let checkpoint = super::ca_checkpoint(&source).expect("empty state checkpoints");

        assert_eq!(checkpoint.lon_cells, source.lon_cells);
        assert_eq!(checkpoint.first_cell, source.first_cell);
        assert!(checkpoint.scratch.capacity() >= cfg.max_tracks);
        assert!(checkpoint.obs.capacity() >= cfg.max_tracks);
        assert!(checkpoint.cands.capacity() >= cfg.max_candidates);
        assert!(checkpoint.open.capacity() >= cfg.max_open);
    }
}

#[cfg(test)]
mod tables_tests {
    #![allow(clippy::expect_used)]

    /// Every table `ca_new` reserves with `table(..)` is a field of `CaTables` and is lent by
    /// `ca_tables_mut`.
    #[test]
    fn every_reserved_table_is_lent() {
        let source = include_str!("state.rs");
        let body = source
            .split("pub fn ca_new(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("ca_new body");
        let lender = source
            .split("pub fn ca_tables_mut(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("lender body");
        let mut fields = 0;
        for line in body.lines() {
            if let Some((name, _)) = line.trim().split_once(": table(") {
                fields += 1;
                assert!(
                    lender.contains(&format!("{name}: &mut st.{name},")),
                    "table {name} is reserved but not lent"
                );
            }
        }
        assert_eq!(fields, 14);
    }
}
