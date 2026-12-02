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
    F_UNCERTAIN, GROUND_UNKNOWN, MAX_VOLUMES, ON_GROUND,
};
use oa_display::core::list::ALIGN_RIGHT;
use oa_display::core::safety::build_ca_status;
use oa_display::traffic::{
    targets_columns, NO_ALT, NO_U16, NO_VRATE, T_COAST, T_GROUND_UNKNOWN, T_ON_GROUND, T_UNCERTAIN,
};
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_table_new, StateTable};

/// Knots to metres a second.
const KT_MPS: f64 = 1852.0 / 3600.0;
/// Right margin and row of the status line, pixels: in the legend strip, clear of the legend.
const RIGHT_MARGIN_PX: i32 = 10;
const ROW_PX: i32 = 20;

/// The conflict-alert state of one run. A7.2: cold struct (one per run).
pub struct ReplayCa {
    state: CaState,
    rows: Vec<CaTrack>,
    closed: AlertLog,
    events: EventLog,
    states: StateTable,
    inhibits: InhibitTable,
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
        alt_lo_ft: -2_000,
        alt_hi_ft: 100_000,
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
        work_budget: 50_000_000,
        eval_budget: pairs,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 20_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
    };
    Ok(ReplayCa {
        state: ca_new(&cfg)?,
        rows: Vec::with_capacity(max_targets),
        closed: alert_log_new(pairs)?,
        events: event_log_new(max_targets)?,
        states: state_table_new(stale_ns, 0).map_err(|_| "net state table refused")?,
        inhibits: inhibits_new(),
        left_out: 0,
        cycles: 0,
    })
}

/// The alerts open now.
pub fn replay_ca_open(ca: &ReplayCa) -> &[Alert] {
    oa_ca::ca_open(&ca.state)
}

/// Runs conflict alert over the targets of the frame `r` has just built at `t_ns`, and draws the
/// status line. Call once per frame, after the frame is built and before it is rasterized, with
/// `t_ns` rising. Returns the number of open alerts.
pub fn replay_ca_frame(r: &mut Replay, ca: &mut ReplayCa, t_ns: i64) -> Result<u64, ReplayError> {
    ca.rows.clear();
    let c = targets_columns(&r.set);
    for i in 0..c.addr.len() {
        let (Some(&gs), Some(&trk)) = (c.gs_dkt.get(i), c.track_ddeg.get(i)) else {
            continue;
        };
        if gs == NO_U16 || trk == NO_U16 {
            ca.left_out += 1;
            continue;
        }
        let (Some(&lat), Some(&lon), Some(&addr), Some(&alt), Some(&vr), Some(&fl)) = (
            c.lat_e7.get(i),
            c.lon_e7.get(i),
            c.addr.get(i),
            c.alt_ft.get(i),
            c.vrate_fpm.get(i),
            c.flags.get(i),
        ) else {
            continue;
        };
        let speed = f64::from(gs) / 10.0 * KT_MPS;
        let course = (f64::from(trk) / 10.0).to_radians();
        ca.rows.push(CaTrack {
            lat_deg: f64::from(lat) * 1e-7,
            lon_deg: f64::from(lon) * 1e-7,
            addr,
            vel_east_mps: (speed * course.sin()) as f32,
            vel_north_mps: (speed * course.cos()) as f32,
            r95_m: c.r95_m.get(i).copied().unwrap_or(f32::NAN),
            alt_ft: if alt == NO_ALT { f32::NAN } else { alt as f32 },
            vrate_fpm: if vr == NO_VRATE {
                f32::NAN
            } else {
                f32::from(vr)
            },
            flags: (if fl & T_COAST != 0 { F_COAST } else { 0 })
                | (if fl & T_UNCERTAIN != 0 {
                    F_UNCERTAIN
                } else {
                    0
                }),
            ground: if fl & T_ON_GROUND != 0 {
                ON_GROUND
            } else if fl & T_GROUND_UNKNOWN != 0 {
                GROUND_UNKNOWN
            } else {
                AIRBORNE
            },
        });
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
    let open = ca_open_len(&ca.state) as u64;
    let x = (r.cfg.width as i32 - RIGHT_MARGIN_PX).saturating_mul(16);
    build_ca_status(
        &mut r.list,
        &ca.states,
        &ca.inhibits,
        t_ns,
        open,
        (x, ROW_PX * 16),
        ALIGN_RIGHT,
    )?;
    Ok(open)
}
