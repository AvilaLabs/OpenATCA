//! The state of conflict alert: the tables, all allocated when it is made. Core (pure).

use alloc::vec::Vec;
use oa_geo::aeqd::Frame;

use crate::grid::{grid_tables, M_PER_DEG_LOW};
use crate::keys::{
    CA_EVAL_BUDGET, CA_GRID_BAND_M, CA_HYSTERESIS_NS, CA_LOOK_AHEAD_NS, CA_MAX_CANDIDATES,
    CA_MAX_OPEN, CA_MAX_SPEED_MPS, CA_MAX_TRACKS, CA_N_VOLUMES, CA_R95_CAP_M, CA_VOLUME_H_M,
    CA_VOLUME_LAT_E7, CA_VOLUME_LON_E7, CA_VOLUME_VERTICES, CA_VOLUME_V_FT, CA_VRATE_BOUND_FPM,
    CA_WORK_BUDGET,
};
use crate::solve::{MAX_ABS_VRATE_FPS, MAX_ALT_FT, MAX_COORD_M, MAX_RADIUS_M, MAX_REL_SPEED_MPS};
use crate::types::{
    Alert, AlertLog, Area, CaConfig, CaTrack, CycleStats, EventLog, Volume, COAST_V_ALLOWANCE_FT,
    F_R95_CLAMPED, MAX_ABS_ALT_FT,
};
use crate::volume::{volume_maxima, widest_minima};
use oa_safety::keys::KeyDoc;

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
    /// 0 for a pair with a backed track, nearest first; 1 plus the rotation distance of the pair for
    /// a pair of two unbacked tracks, so that a full table keeps every backed pair before any
    /// unbacked one and the unbacked ones in the order of the cursor (`CaState::rot`).
    pub(crate) rank: u64,
    /// Squared flat-earth separation, whole square metres.
    pub(crate) d2: u64,
    pub(crate) i: u32,
    pub(crate) j: u32,
}
// Budget: one per pair inside the grid's reach, sorted every cycle.
const _: () = assert!(core::mem::size_of::<Cand>() == 24);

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
    /// The same for a pair of eligible tracks ([`widest_minima`]), by which it is ranked.
    pub(crate) h_eligible_m: f64,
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
    /// The time of the cycle before the last.
    pub(crate) before_ns: i64,
    pub(crate) started: bool,
    pub(crate) totals: CycleStats,
    /// Rows lost before reaching the next cycle, told by the caller.
    pub(crate) lost_input: u64,
    pub(crate) lost_input_overflow: bool,
    /// The pair key the rotation of unbacked pairs starts from: after a cycle that dropped
    /// candidates, the first pair after the last unbacked one it kept.
    pub(crate) rot: u64,
    /// The address of the first track the last scan did not reach, or 0 when it reached them all:
    /// the next scan starts there.
    pub(crate) scan_from: u32,
    /// The most grid work one track's search spent in the last cycle (`TRACK_WORK_CAP` limits it).
    pub(crate) track_work_max: u64,
    /// [`crate::ahead::WORK_MAX`]; less in a test.
    pub(crate) ahead_work_max: u64,
    /// The pairs that entered conflict while the open table was full, with what their evaluation saw,
    /// for the end of the cycle (`second_pass`); empty between cycles.
    pub(crate) deferred: Vec<crate::cycle::Deferred>,
    /// The addresses, sorted, the shell names untracked for the next cycle only
    /// ([`ca_set_untracked`]); a pair of two of them raises no alert (OA-CA-078). Taken empty by the
    /// cycle that reads it, so a cycle the shell did not tell runs as it always did.
    pub(crate) untracked: Vec<u32>,
}

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn ca_checkpoint(state: &CaState) -> Option<CaState> {
    Some(CaState {
        cfg: state.cfg,
        look_ahead_s: state.look_ahead_s,
        h_max_m: state.h_max_m,
        h_eligible_m: state.h_eligible_m,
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
        before_ns: state.before_ns,
        started: state.started,
        totals: state.totals,
        lost_input: state.lost_input,
        lost_input_overflow: state.lost_input_overflow,
        rot: state.rot,
        scan_from: state.scan_from,
        track_work_max: state.track_work_max,
        ahead_work_max: state.ahead_work_max,
        deferred: checkpoint_vec(&state.deferred, state.cfg.max_open)?,
        untracked: checkpoint_vec(&state.untracked, state.cfg.max_tracks)?,
    })
}

pub(crate) const MAX_TRACKS_LIMIT: usize = 1 << 20;
// The key table of the evaluation sort holds at most this many candidates (24 B each, about
// 100 MiB); a cycle with more sorts by the comparator that recomputes the key.
const SORT_KEYS_MAX: usize = 1 << 22;
pub(crate) const MAX_OPEN_LIMIT: usize = 1 << 20;
// Sizing (C2): a cycle finds at most `work_budget` candidate pairs, because the grid scan spends a
// unit of work on each track it meets in a cell before it appends that pair; the regional session
// sizes the table to the smaller of that and every pair of its tracks (8,388,608 pairs of 16 B,
// 128 MiB, at 12,288 tracks), reserved but touched only as pairs are found. 2^27 = 134,217,728
// leaves room for a larger profile without another change; no checked-in profile may reserve more
// than it measured a need for.
pub(crate) const MAX_CANDIDATES_LIMIT: usize = 1 << 27;
/// The largest speed the configuration may allow, metres per second (a bound of the solver).
pub(crate) const MAX_SPEED_LIMIT_MPS: f64 = 1.0e3;
pub(crate) const MAX_VOLUME_H_M: f64 = 1.0e5;
pub(crate) const MAX_VOLUME_V_FT: f64 = 1.0e5;
// Plausibility floors: 0.5 NM is 926 m. They catch unit errors (feet or nautical miles entered as
// metres), not a judgement of what a facility's minima ought to be.
pub(crate) const MIN_VOLUME_H_M: f64 = 926.0;
pub(crate) const MIN_VOLUME_V_FT: f64 = 200.0;
pub(crate) const NS_PER_S: f64 = 1.0e9;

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
            if !CA_VOLUME_LAT_E7.admits(f64::from(*lat_min_e7))
                || !CA_VOLUME_LAT_E7.admits(f64::from(*lat_max_e7))
                || !CA_VOLUME_LON_E7.admits(f64::from(*lon_min_e7))
                || !CA_VOLUME_LON_E7.admits(f64::from(*lon_max_e7))
            {
                return Err("volume box off the globe");
            }
            Ok(())
        }
        Area::Polygon(p) => {
            if !CA_VOLUME_VERTICES.admits(f64::from(p.n)) {
                return Err("volume polygon vertex count");
            }
            Ok(())
        }
    }
}

/// A volume minimum inside its row; a positive value under the plausibility floor is refused with
/// the text of the floor (a unit error), any other value outside the row by the key's name.
fn check_minimum(
    key: &KeyDoc,
    v: f64,
    floor: f64,
    below: &'static str,
) -> Result<(), &'static str> {
    if v.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
        return Err(key.name);
    }
    if v < floor {
        return Err(below);
    }
    key.require(v)
}

pub(crate) fn check_volume(v: &Volume) -> Result<(), &'static str> {
    check_minimum(
        &CA_VOLUME_H_M,
        v.h_m,
        MIN_VOLUME_H_M,
        "volume h_m below 0.5 NM",
    )?;
    check_minimum(
        &CA_VOLUME_V_FT,
        v.v_ft,
        MIN_VOLUME_V_FT,
        "volume v_ft below 200 ft",
    )?;
    if v.alt_lo_ft > v.alt_hi_ft {
        return Err("volume altitude band reversed");
    }
    check_area(&v.area)
}

/// Refuses a configuration that is out of range; the text names the value. The largest radius
/// the candidate scan can need (look-ahead times twice the largest speed, plus the largest
/// horizontal minimum and two radii) must stay within the solver's bound.
pub fn ca_check(c: &CaConfig) -> Result<(), &'static str> {
    CA_MAX_TRACKS.require(c.max_tracks as f64)?;
    CA_MAX_OPEN.require(c.max_open as f64)?;
    CA_MAX_CANDIDATES.require(c.max_candidates as f64)?;
    CA_LOOK_AHEAD_NS.require(c.look_ahead_ns as f64)?;
    CA_HYSTERESIS_NS.require(c.hysteresis_ns as f64)?;
    CA_VRATE_BOUND_FPM.require(c.vrate_bound_fpm)?;
    CA_WORK_BUDGET.require(c.work_budget as f64)?;
    CA_EVAL_BUDGET.require(c.eval_budget as f64)?;
    CA_MAX_SPEED_MPS.require(c.max_speed_mps)?;
    CA_R95_CAP_M.require(c.r95_cap_m)?;
    CA_GRID_BAND_M.require(c.grid_band_m)?;
    CA_N_VOLUMES.require(c.n_volumes as f64)?;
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
    pub untracked: &'a mut Vec<u32>,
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
        untracked: &mut st.untracked,
    }
}

/// Conflict alert with every table allocated for `cfg`.
pub fn ca_new(cfg: &CaConfig) -> Result<CaState, &'static str> {
    ca_check(cfg)?;
    let band_deg = cfg.grid_band_m / M_PER_DEG_LOW;
    let (lon_cells, first_cell, cos_edge) = grid_tables(band_deg).ok_or("grid too fine")?;
    let (h_max_m, v_max_ft) = volume_maxima(cfg);
    let (h_eligible_m, _) = widest_minima(cfg, false);
    Ok(CaState {
        cfg: *cfg,
        look_ahead_s: cfg.look_ahead_ns as f64 / NS_PER_S,
        h_max_m,
        h_eligible_m,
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
        before_ns: i64::MIN,
        started: false,
        totals: CycleStats::default(),
        lost_input: 0,
        lost_input_overflow: false,
        rot: 0,
        scan_from: 0,
        track_work_max: 0,
        ahead_work_max: crate::ahead::WORK_MAX,
        // Reserved here so a shortfall shows at start, but not lent to the start-time touch: its pages
        // are written only in a cycle that finds the open table full.
        deferred: table::<crate::cycle::Deferred>(cfg.max_open)?,
        untracked: table(cfg.max_tracks)?,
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
    pub untracked: &'a Vec<u32>,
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
        untracked: &st.untracked,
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

/// Names the aircraft the shell holds untracked for the next cycle: a pair of two of them that is in
/// conflict raises no alert and is counted ([`CycleStats::untracked_pairs`], OA-CA-078). The
/// shell decides who they are (both on Mode A code 1200 and no flight plan); conflict alert does not
/// know why. The list is for that cycle alone: the cycle that reads it empties it, so a cycle the
/// shell did not tell names none. The addresses are taken in any order and are kept sorted; one
/// that does not fit the table (the capacity of the row table, which a list of the cycle's own
/// rows never exceeds) is not named and keeps alerting. Returns how many were left out that way.
/// Never allocates.
pub fn ca_set_untracked(st: &mut CaState, addresses: &[u32]) -> usize {
    ca_untracked_begin(st);
    let mut left_out = 0;
    for &address in addresses {
        if !ca_untracked_push(st, address) {
            left_out += 1;
        }
    }
    ca_untracked_end(st);
    left_out
}

/// The same list built one aircraft at a time, so the shell fills the reserved table without a list
/// of its own: [`ca_untracked_begin`] empties it, [`ca_untracked_push`] names an aircraft and
/// [`ca_untracked_end`] sorts it. The cycle reads the list as it stands, so a list begun and not
/// ended is read unsorted: end it before the cycle. Never allocates.
pub fn ca_untracked_begin(st: &mut CaState) {
    st.untracked.clear();
}

/// Judges every pair by the minima of where it is only, from the next cycle on, so that a test can hold the
/// minima of a later place (OA-CA-070) against what there would be without them.
#[doc(hidden)]
pub fn ca_judge_by_now_only(st: &mut CaState) {
    st.ahead_work_max = 0;
}

/// Names `address` untracked for the next cycle. False when the table has no room (as many as
/// the row table holds), in which case it is not named and keeps alerting.
pub fn ca_untracked_push(st: &mut CaState, address: u32) -> bool {
    if st.untracked.len() < st.cfg.max_tracks {
        st.untracked.push(address);
        true
    } else {
        false
    }
}

/// Puts the list in order and drops an address named twice.
pub fn ca_untracked_end(st: &mut CaState) {
    st.untracked.sort_unstable();
    st.untracked.dedup();
}

/// The most grid work one track's search spent in the last cycle.
pub fn ca_last_max_track_work(st: &CaState) -> u64 {
    st.track_work_max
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
            development_settings: false,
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

    // Derivation: each limit is refused one past its edge with the name of the value, and a box is
    // refused when it is empty or reversed in either axis, and when any one of its four edges is past
    // the globe (latitude 90 degrees = 900,000,000, longitude 180 degrees = 1,800,000,000 in 1e-7
    // degree units); a polygon needs 3 to 32 vertices.
    // REQ: OA-CA-013
    #[test]
    fn a_configuration_past_each_limit_is_refused_with_the_name_of_the_value() {
        let refused = |change: &dyn Fn(&mut CaConfig)| {
            let mut c = config();
            change(&mut c);
            super::ca_check(&c)
        };
        assert_eq!(super::ca_check(&config()), Ok(()));
        assert_eq!(
            refused(&|c| c.max_tracks = super::MAX_TRACKS_LIMIT + 1),
            Err("max_tracks")
        );
        assert_eq!(
            refused(&|c| c.max_open = super::MAX_OPEN_LIMIT + 1),
            Err("max_open")
        );
        assert_eq!(
            refused(&|c| c.max_speed_mps = super::MAX_SPEED_LIMIT_MPS + 1.0),
            Err("max_speed_mps")
        );
        assert_eq!(refused(&|c| c.grid_band_m = f64::NAN), Err("grid_band_m"));
        assert_eq!(refused(&|c| c.grid_band_m = 999.0), Err("grid_band_m"));
        let boxed = |lat_min_e7, lat_max_e7, lon_min_e7, lon_max_e7| Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        };
        let area = |a: Area| super::check_area(&a);
        assert_eq!(area(boxed(-1, 1, -1, 1)), Ok(()));
        assert_eq!(
            area(boxed(1, 1, -1, 1)),
            Err("volume box empty or reversed")
        );
        assert_eq!(
            area(boxed(-1, 1, 1, -1)),
            Err("volume box empty or reversed")
        );
        assert_eq!(
            area(boxed(
                -900_000_000,
                900_000_000,
                -1_800_000_000,
                1_800_000_000
            )),
            Ok(())
        );
        for off in [
            boxed(-900_000_001, 1, -1, 1),
            boxed(-1, 900_000_001, -1, 1),
            boxed(-1, 1, -1_800_000_001, 1),
            boxed(-1, 1, -1, 1_800_000_001),
        ] {
            assert_eq!(area(off), Err("volume box off the globe"));
        }
        let polygon = |n: u8| {
            let mut p = oa_safety::geom::POLYGON_EMPTY;
            p.n = n;
            Area::Polygon(p)
        };
        assert_eq!(area(polygon(2)), Err("volume polygon vertex count"));
        assert_eq!(area(polygon(3)), Ok(()));
        assert_eq!(area(polygon(32)), Ok(()));
        assert_eq!(area(polygon(33)), Err("volume polygon vertex count"));
    }

    // Derivation: lost rows are added to the count the next cycle reports; a sum past `u64::MAX`
    // holds the count at `u64::MAX` and sets the flag that says the count is a floor.
    // REQ: OA-CA-011
    #[test]
    fn lost_rows_past_the_count_range_saturate_and_set_the_overflow_flag() {
        let mut st = super::ca_new(&config()).expect("fixture configuration is valid");
        super::ca_note_lost_input(&mut st, 5);
        super::ca_note_lost_input(&mut st, 2);
        assert_eq!((st.lost_input, st.lost_input_overflow), (7, false));
        super::ca_note_lost_input(&mut st, u64::MAX);
        assert_eq!((st.lost_input, st.lost_input_overflow), (u64::MAX, true));
    }

    // Derivation: the read-only view of the buffers lends each table of the state itself, not a copy.
    // REQ: OA-CA-013
    #[test]
    fn the_buffer_view_lends_the_tables_of_the_state() {
        let st = super::ca_new(&config()).expect("fixture configuration is valid");
        let view = super::ca_buffers(&st);
        assert!(core::ptr::eq(view.lon_cells, &st.lon_cells));
        assert!(core::ptr::eq(view.first_cell, &st.first_cell));
        assert!(core::ptr::eq(view.cos_edge, &st.cos_edge));
        assert!(core::ptr::eq(view.scratch, &st.scratch));
        assert!(core::ptr::eq(view.obs, &st.obs));
        assert!(core::ptr::eq(view.cos_lat, &st.cos_lat));
        assert!(core::ptr::eq(view.tan_lat, &st.tan_lat));
        assert!(core::ptr::eq(view.unit, &st.unit));
        assert!(core::ptr::eq(view.speed, &st.speed));
        assert!(core::ptr::eq(view.frames, &st.frames));
        assert!(core::ptr::eq(view.keys, &st.keys));
        assert!(core::ptr::eq(view.cands, &st.cands));
        assert!(core::ptr::eq(view.open, &st.open));
        assert!(core::ptr::eq(view.alt_prev, &st.alt_prev));
        assert!(core::ptr::eq(view.alt_next, &st.alt_next));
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
        assert_eq!(fields, 15);
    }

    /// A capacity the allocator cannot give comes back as the named error, not an abort.
    // REQ: OA-CA-013
    #[test]
    fn a_table_the_allocator_cannot_give_is_refused_with_its_text() {
        let refused = super::table::<u8>(usize::MAX);
        assert_eq!(
            refused.err(),
            Some("a table's capacity cannot be allocated")
        );
        let given = super::table::<u64>(3).expect("three words");
        assert!(given.is_empty());
        assert!(given.capacity() >= 3);
    }
}
