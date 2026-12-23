//! Conflict alert in the replay (**shell**, B1): the frame's targets go to `oa-ca` as tracks, once
//! a frame, and the result is drawn as the status line the demonstration engine draws
//! (`oa_display::safety::build_ca_status`), so the scope says `CA ACTIVE, <n> ALERTS` as the
//! product does. The pair itself is not marked: the display has no marker for a conflict pair.
//!
//! Conflict alert sees what the frame shows: targets on the map with a position, ground speed
//! and track. A target without a ground speed or track is left out and counted. The settings are
//! a preview adaptation (3 nm, 1,000 ft, 60 s look-ahead), as in the demonstration engine; they
//! are not a facility's.

use crate::frame::{Replay, ReplayError};
use oa_ca::{
    alert_log_clear, alert_log_new, ca_cycle, ca_new, ca_open_len, event_log_clear, event_log_new,
    Alert, AlertLog, Area, CaConfig, CaState, CaTrack, EventLog, Volume, AIRBORNE, F_COAST,
    F_UNCERTAIN, MAX_VOLUMES,
};
use oa_display::core::list::{push_text, ALIGN_RIGHT};
use oa_display::core::palette::DIM_TEXT;
use oa_display::core::safety::{build_ca_status_with, CaStatusPlace};
use oa_display::core::scene::LAYER_TEXT;
use oa_display::traffic::{
    flash_at, targets_columns, AlertState, BlockAlertMark, BlockMarks, TargetColumns, NO_ALT,
    NO_U16, NO_VRATE, T_COAST, T_UNCERTAIN,
};
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_table_new, StateTable};

/// Both doubts of a track.
const F_BOTH: u8 = 3;
/// Knots to metres a second.
const KT_MPS: f64 = 1852.0 / 3600.0;
/// Right margin and row of the status line, pixels: in the legend strip, clear of the legend.
const RIGHT_MARGIN_PX: i32 = 10;
const ROW_PX: i32 = 20;
/// The line under it: the replay judges at 3 NM with no check of the reports.
const NOTE_ROW_PX: i32 = 34;
const NOTE: &str = "CA AT 3 NM, NO ELIGIBILITY CHECK";

/// The conflict-alert state of one run. A7.2: cold struct (one per run).
pub struct ReplayCa {
    state: CaState,
    rows: Vec<CaTrack>,
    closed: AlertLog,
    events: EventLog,
    states: StateTable,
    inhibits: InhibitTable,
    /// The aircraft of the open pairs, by address, for the alert tags on the blocks.
    marks: Vec<BlockAlertMark>,
    /// Targets left out of conflict alert for want of a ground speed or track, all frames.
    pub left_out: u64,
    /// Frames run.
    pub cycles: u64,
}

/// A conflict alert for up to `max_targets` targets a frame. `stale_ns` is how long the net's
/// last report may stand before the status reads unavailable: give several frame steps.
pub fn replay_ca_new(max_targets: usize, stale_ns: i64) -> Result<ReplayCa, &'static str> {
    let volume = Volume {
        area: Area::Box {
            lat_min_e7: -900_000_000,
            lat_max_e7: 900_000_000,
            lon_min_e7: -1_800_000_000,
            lon_max_e7: 1_800_000_000,
        },
        // No volume is listed, so every pair takes these minima at any altitude.
        alt_lo_ft: i32::MIN,
        alt_hi_ft: i32::MAX,
        h_m: 3.0 * 1852.0,
        v_ft: 1000.0,
    };
    let pairs = max_targets.saturating_mul(16).max(16);
    let cfg = CaConfig {
        max_tracks: max_targets,
        max_open: pairs,
        max_candidates: pairs,
        look_ahead_ns: 60_000_000_000,
        hysteresis_ns: 5_000_000_000,
        vrate_bound_fpm: oa_ca::DEFAULT_VRATE_BOUND_FPM,
        work_budget: 50_000_000,
        eval_budget: pairs,
        max_speed_mps: 700.0,
        r95_cap_m: oa_ca::R95_CAP_M,
        grid_band_m: 20_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    };
    Ok(ReplayCa {
        state: ca_new(&cfg)?,
        rows: Vec::with_capacity(max_targets),
        closed: alert_log_new(pairs)?,
        events: event_log_new(max_targets)?,
        states: state_table_new(stale_ns, 0).map_err(|_| "net state table refused")?,
        inhibits: inhibits_new(),
        marks: Vec::with_capacity(max_targets),
        left_out: 0,
        cycles: 0,
    })
}

/// The alerts open now.
pub fn replay_ca_open(ca: &ReplayCa) -> &[Alert] {
    oa_ca::ca_open(&ca.state)
}

/// The conflict-alert track of target `i` of `c`: its position, the velocity from its ground speed
/// and track, its altitude and rate where it has them, and whether it coasts or is uncertain.
/// `None` for a target without a ground speed or track. The replay's targets carry no ground
/// state, so every track is airborne.
pub fn ca_track_of(c: &TargetColumns<'_>, i: usize) -> Option<CaTrack> {
    let (gs, trk) = (*c.gs_dkt.get(i)?, *c.track_ddeg.get(i)?);
    if gs == NO_U16 || trk == NO_U16 {
        return None;
    }
    let (alt, vr, fl) = (*c.alt_ft.get(i)?, *c.vrate_fpm.get(i)?, *c.flags.get(i)?);
    let speed = f64::from(gs) / 10.0 * KT_MPS;
    let course = (f64::from(trk) / 10.0).to_radians();
    Some(CaTrack {
        lat_deg: f64::from(*c.lat_e7.get(i)?) * 1e-7,
        lon_deg: f64::from(*c.lon_e7.get(i)?) * 1e-7,
        addr: *c.addr.get(i)?,
        vel_east_mps: (speed * oa_math::sin(course)) as f32,
        vel_north_mps: (speed * oa_math::cos(course)) as f32,
        r95_m: c.r95_m.get(i).copied().unwrap_or(f32::NAN),
        alt_ft: if alt == NO_ALT { f32::NAN } else { alt as f32 },
        vrate_fpm: if vr == NO_VRATE {
            f32::NAN
        } else {
            f32::from(vr)
        },
        flags: match (fl & T_COAST != 0, fl & T_UNCERTAIN != 0) {
            (false, false) => 0,
            (true, false) => F_COAST,
            (false, true) => F_UNCERTAIN,
            (true, true) => F_BOTH,
        },
        ground: AIRBORNE,
        alt_age_ds: oa_ca::ALT_AGE_UNKNOWN_DS,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    })
}

/// Runs conflict alert over the targets of the frame `r` has just built at `t_ns`, and draws the
/// status line. Call once per frame, after the frame is built and before it is rasterized, with
/// `t_ns` rising. Returns the number of open alerts. The blocks carry no tag from this call: a
/// run that wants them calls [`replay_ca_cycle`] before the frame is built, then
/// [`replay_ca_status`] after it.
pub fn replay_ca_frame(r: &mut Replay, ca: &mut ReplayCa, t_ns: i64) -> Result<u64, ReplayError> {
    let open = replay_ca_cycle(r, ca, t_ns);
    replay_ca_status(r, ca, t_ns, open)?;
    Ok(open)
}

/// One conflict-alert cycle over the targets in `r.set` (put there by `replay_prepare`) at
/// `t_ns`, and the tags for the blocks. Returns the number of open alerts. Call once a frame,
/// with `t_ns` rising, before the frame is built.
pub fn replay_ca_cycle(r: &Replay, ca: &mut ReplayCa, t_ns: i64) -> u64 {
    ca.rows.clear();
    let c = targets_columns(&r.set);
    for i in 0..c.addr.len() {
        match ca_track_of(&c, i) {
            Some(t) => ca.rows.push(t),
            None => ca.left_out += 1,
        }
    }
    alert_log_clear(&mut ca.closed);
    event_log_clear(&mut ca.events);
    ca_cycle(
        &mut ca.state,
        t_ns,
        &ca.rows,
        &mut ca.closed,
        &mut ca.events,
        &mut ca.states,
    );
    ca.cycles += 1;
    ca.marks.clear();
    for alert in oa_ca::ca_open(&ca.state) {
        // An aircraft in two alerts takes the higher grade (OA-DSP-174).
        let grade = oa_ca::grade::grade_now(alert).rank();
        for address in [alert.addr_a, alert.addr_b] {
            match ca.marks.binary_search_by_key(&address, |m| m.address) {
                Ok(at) => {
                    if let Some(mark) = ca.marks.get_mut(at) {
                        mark.conflict_grade = mark.conflict_grade.max(grade);
                    }
                }
                Err(at) => ca.marks.insert(
                    at,
                    BlockAlertMark {
                        address,
                        // The replay has no acknowledge input: an alert is never acknowledged.
                        conflict: AlertState::Unacknowledged,
                        terrain: AlertState::None,
                        altitude: AlertState::None,
                        route: AlertState::None,
                        sua: AlertState::None,
                        conflict_grade: grade,
                    },
                ),
            }
        }
    }
    ca_open_len(&ca.state) as u64
}

/// The tags of the last [`replay_ca_cycle`], flashing in the phase of `t_ns`.
pub fn replay_ca_marks(ca: &ReplayCa, t_ns: i64) -> BlockMarks<'_> {
    BlockMarks {
        alerts: &ca.marks,
        flash: flash_at(t_ns),
        // The replay has no flight data, so no altitude is assigned (the no-assigned form), and no
        // sector assignment, so every track is of unknown ownership (green, with a full block).
        ..BlockMarks::default()
    }
}

/// Draws the conflict-alert status line of the last cycle, `open` alerts.
pub fn replay_ca_status(
    r: &mut Replay,
    ca: &ReplayCa,
    t_ns: i64,
    open: u64,
) -> Result<(), ReplayError> {
    let x = (r.cfg.width as i32 - RIGHT_MARGIN_PX).saturating_mul(16);
    let place = CaStatusPlace {
        at: (x, ROW_PX * 16),
        align: ALIGN_RIGHT,
    };
    build_ca_status_with(
        &mut r.list,
        &ca.states,
        &ca.inhibits,
        t_ns,
        open,
        place,
        &r.sizes,
    )?;
    push_text(
        &mut r.list,
        (x, NOTE_ROW_PX * 16),
        r.sizes.status_area,
        ALIGN_RIGHT,
        DIM_TEXT,
        LAYER_TEXT,
        NOTE,
    )?;
    Ok(())
}
