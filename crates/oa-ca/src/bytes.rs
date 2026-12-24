//! The state of conflict alert as bytes. [`ca_encode`] writes what one cycle leaves for the next,
//! floats by their bits; [`ca_decode`] reads it into a state made by [`ca_new`] for the caller's
//! configuration. Every type is taken apart with no `..`, so a new field does not compile until it
//! is written here or named as not written. Bytes that do not fit the configuration's tables are
//! refused by field name.

use alloc::vec::Vec;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use crate::state::{ca_new, AltRec, CaState};
use crate::types::{Alert, AlertLog, AltLost, CaConfig, CycleStats, EventLog};

/// The configuration the state was made for, which [`ca_decode`] is given.
pub fn ca_config(st: &CaState) -> CaConfig {
    st.cfg
}

/// Appends the state of conflict alert.
pub fn ca_encode(st: &CaState, enc: &mut Enc) {
    let CaState {
        // The caller gives it to the reader.
        cfg: _,
        // Derived from the configuration by `ca_new`, here to `cos_edge`.
        look_ahead_s: _,
        h_max_m: _,
        h_eligible_m: _,
        v_max_ft: _,
        band_deg: _,
        lon_cells: _,
        first_cell: _,
        cos_edge: _,
        // Scratch: `load` starts with `st.scratch.clear()` and `st.obs.clear()`. `obs` is read
        // between cycles only by `ca_clamped`, for the cycle just run.
        scratch: _,
        obs: _,
        // Scratch: `grid_build` starts with `st.cos_lat.clear()`, `st.tan_lat.clear()`,
        // `st.speed.clear()` and `st.keys.clear()`, and does `st.unit.clear()` before its use.
        cos_lat: _,
        tan_lat: _,
        unit: _,
        speed: _,
        // Scratch: the cycle does `st.frames.clear()` and `st.origin_vel.clear()` after the grid.
        frames: _,
        origin_vel: _,
        keys: _,
        // Scratch: the cycle does `st.cands.clear()`; `sort_for_evaluation` does `keyed.clear()`.
        cands: _,
        sort_keys: _,
        // Derived from the configuration.
        sort_keys_max: _,
        open,
        alt_prev,
        // Scratch: `alt_lost` starts with `st.alt_next.clear()`.
        alt_next: _,
        last_ns,
        before_ns,
        started,
        totals,
        lost_input,
        lost_input_overflow,
        rot,
        scan_from,
        track_work_max,
        // The constant `ahead::WORK_MAX`; only a test lowers it.
        ahead_work_max: _,
        // Scratch: the cycle does `st.deferred.clear()` before the grid scan.
        deferred: _,
        untracked,
    } = st;
    alerts_encode(open, enc);
    enc.usize(alt_prev.len());
    for AltRec { addr, alt_ft } in alt_prev {
        enc.u32(*addr);
        enc.f32(*alt_ft);
    }
    enc.i64(*last_ns);
    enc.i64(*before_ns);
    enc.bool(*started);
    stats_encode(totals, enc);
    enc.u64(*lost_input);
    enc.bool(*lost_input_overflow);
    enc.u64(*rot);
    enc.u32(*scan_from);
    enc.u64(*track_work_max);
    enc.usize(untracked.len());
    for addr in untracked {
        enc.u32(*addr);
    }
}

/// The state [`ca_encode`] wrote, for the configuration it was written under. It does in every
/// later cycle what the written one does.
pub fn ca_decode(cfg: &CaConfig, dec: &mut Dec<'_>) -> Result<CaState, CodecError> {
    let mut st = ca_new(cfg).map_err(|_| CodecError::BadValue("config"))?;
    alerts_decode(dec, &mut st.open, cfg.max_open, "open")?;
    for _ in 0..dec.len(cfg.max_tracks, "alt_prev")? {
        st.alt_prev.push(AltRec {
            addr: dec.u32()?,
            alt_ft: dec.f32()?,
        });
    }
    st.last_ns = dec.i64()?;
    st.before_ns = dec.i64()?;
    st.started = dec.bool()?;
    st.totals = stats_decode(dec)?;
    st.lost_input = dec.u64()?;
    st.lost_input_overflow = dec.bool()?;
    st.rot = dec.u64()?;
    st.scan_from = dec.u32()?;
    st.track_work_max = dec.u64()?;
    for _ in 0..dec.len(cfg.max_tracks, "untracked")? {
        st.untracked.push(dec.u32()?);
    }
    Ok(st)
}

/// Appends a log of finished alerts.
pub fn alert_log_encode(log: &AlertLog, enc: &mut Enc) {
    let AlertLog {
        capacity,
        overflow,
        items,
    } = log;
    enc.usize(*capacity);
    enc.u64(*overflow);
    alerts_encode(items, enc);
}

/// Reads the log [`alert_log_encode`] wrote into one made with the same capacity.
pub fn alert_log_decode(log: &mut AlertLog, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.usize()? == log.capacity, "alerts.capacity")?;
    log.overflow = dec.u64()?;
    log.items.clear();
    alerts_decode(dec, &mut log.items, log.capacity, "alerts.items")
}

/// Appends a log of altitude losses.
pub fn event_log_encode(log: &EventLog, enc: &mut Enc) {
    let EventLog {
        capacity,
        overflow,
        items,
    } = log;
    enc.usize(*capacity);
    enc.u64(*overflow);
    enc.usize(items.len());
    for lost in items {
        let AltLost {
            t_ns,
            addr,
            last_alt_ft,
            lat_e7,
            lon_e7,
            flags,
            ground,
        } = lost;
        enc.i64(*t_ns);
        enc.u32(*addr);
        enc.f32(*last_alt_ft);
        enc.i32(*lat_e7);
        enc.i32(*lon_e7);
        enc.u8(*flags);
        enc.u8(*ground);
    }
}

/// Reads the log [`event_log_encode`] wrote into one made with the same capacity.
pub fn event_log_decode(log: &mut EventLog, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.usize()? == log.capacity, "events.capacity")?;
    log.overflow = dec.u64()?;
    log.items.clear();
    for _ in 0..dec.len(log.capacity, "events.items")? {
        log.items.push(AltLost {
            t_ns: dec.i64()?,
            addr: dec.u32()?,
            last_alt_ft: dec.f32()?,
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
            flags: dec.u8()?,
            ground: dec.u8()?,
        });
    }
    Ok(())
}

fn alerts_encode(alerts: &[Alert], enc: &mut Enc) {
    enc.usize(alerts.len());
    for alert in alerts {
        alert_encode(alert, enc);
    }
}

/// Reads at most `max` alerts into the empty list `into`; more are refused as `field`.
fn alerts_decode(
    dec: &mut Dec<'_>,
    into: &mut Vec<Alert>,
    max: usize,
    field: &'static str,
) -> Result<(), CodecError> {
    for _ in 0..dec.len(max, field)? {
        into.push(alert_decode(dec)?);
    }
    Ok(())
}

fn alert_encode(a: &Alert, enc: &mut Enc) {
    let Alert {
        addr_a,
        addr_b,
        start_ns,
        end_ns,
        peak_ns,
        ttl_first_s,
        ttl_peak_s,
        h_now_peak_m,
        h_miss_peak_m,
        min_h_miss_m,
        min_v_miss_ft,
        h_eff_m,
        v_eff_ft,
        alt_ft,
        lat_e7,
        lon_e7,
        ticks_conflict,
        ticks_current,
        ticks_unevaluated,
        flags,
        ground_either,
        later_ds,
        area_shown,
    } = a;
    enc.u32(*addr_a);
    enc.u32(*addr_b);
    enc.i64(*start_ns);
    enc.i64(*end_ns);
    enc.i64(*peak_ns);
    for value in [
        ttl_first_s,
        ttl_peak_s,
        h_now_peak_m,
        h_miss_peak_m,
        min_h_miss_m,
        min_v_miss_ft,
        h_eff_m,
        v_eff_ft,
        alt_ft,
    ] {
        enc.f32(*value);
    }
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.u32(*ticks_conflict);
    enc.u32(*ticks_current);
    enc.u32(*ticks_unevaluated);
    enc.u16(*flags);
    enc.u8(*ground_either);
    enc.u8(*later_ds);
    enc.u32(*area_shown);
}

fn alert_decode(dec: &mut Dec<'_>) -> Result<Alert, CodecError> {
    Ok(Alert {
        addr_a: dec.u32()?,
        addr_b: dec.u32()?,
        start_ns: dec.i64()?,
        end_ns: dec.i64()?,
        peak_ns: dec.i64()?,
        ttl_first_s: dec.f32()?,
        ttl_peak_s: dec.f32()?,
        h_now_peak_m: dec.f32()?,
        h_miss_peak_m: dec.f32()?,
        min_h_miss_m: dec.f32()?,
        min_v_miss_ft: dec.f32()?,
        h_eff_m: dec.f32()?,
        v_eff_ft: dec.f32()?,
        alt_ft: dec.f32()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        ticks_conflict: dec.u32()?,
        ticks_current: dec.u32()?,
        ticks_unevaluated: dec.u32()?,
        flags: dec.u16()?,
        ground_either: dec.u8()?,
        later_ds: dec.u8()?,
        area_shown: dec.u32()?,
    })
}

fn stats_encode(stats: &CycleStats, enc: &mut Enc) {
    let CycleStats {
        cycles,
        out_of_order,
        tracks,
        rows_bad,
        rows_bad_lat,
        rows_bad_lon,
        rows_bad_velocity_component,
        rows_bad_speed,
        rows_bad_altitude,
        rows_bad_vrate,
        rows_duplicate,
        rows_over_capacity,
        rows_high_lat,
        r95_clamped,
        grid_work,
        tracks_unscanned,
        pairs_chord,
        candidates,
        pairs_skipped_vertical,
        candidates_dropped,
        evaluated,
        not_evaluated,
        eval_failed,
        ahead_pairs,
        ahead_stepped,
        ahead_work,
        not_looked_ahead,
        ground_excluded,
        beyond_reach,
        alt_unknown_pairs,
        in_conflict,
        suppressed,
        untracked_pairs,
        suppressions_dropped,
        control_lookup_refused,
        opened,
        closed,
        ground_closed,
        open_dropped,
        open_evicted,
        alt_lost,
        alt_lost_dropped,
        alerts_dropped,
        net_refused,
        rate_unknown_pairs,
        rows_lost_upstream,
        finish_dropped,
        count_overflow,
    } = stats;
    for value in [
        cycles,
        out_of_order,
        tracks,
        rows_bad,
        rows_bad_lat,
        rows_bad_lon,
        rows_bad_velocity_component,
        rows_bad_speed,
        rows_bad_altitude,
        rows_bad_vrate,
        rows_duplicate,
        rows_over_capacity,
        rows_high_lat,
        r95_clamped,
        grid_work,
        tracks_unscanned,
        pairs_chord,
        candidates,
        pairs_skipped_vertical,
        candidates_dropped,
        evaluated,
        not_evaluated,
        eval_failed,
        ahead_pairs,
        ahead_stepped,
        ahead_work,
        not_looked_ahead,
        ground_excluded,
        beyond_reach,
        alt_unknown_pairs,
        in_conflict,
        suppressed,
        untracked_pairs,
        suppressions_dropped,
        control_lookup_refused,
        opened,
        closed,
        ground_closed,
        open_dropped,
        open_evicted,
        alt_lost,
        alt_lost_dropped,
        alerts_dropped,
        net_refused,
        rate_unknown_pairs,
        rows_lost_upstream,
        finish_dropped,
    ] {
        enc.u64(*value);
    }
    enc.bool(*count_overflow);
}

fn stats_decode(dec: &mut Dec<'_>) -> Result<CycleStats, CodecError> {
    Ok(CycleStats {
        cycles: dec.u64()?,
        out_of_order: dec.u64()?,
        tracks: dec.u64()?,
        rows_bad: dec.u64()?,
        rows_bad_lat: dec.u64()?,
        rows_bad_lon: dec.u64()?,
        rows_bad_velocity_component: dec.u64()?,
        rows_bad_speed: dec.u64()?,
        rows_bad_altitude: dec.u64()?,
        rows_bad_vrate: dec.u64()?,
        rows_duplicate: dec.u64()?,
        rows_over_capacity: dec.u64()?,
        rows_high_lat: dec.u64()?,
        r95_clamped: dec.u64()?,
        grid_work: dec.u64()?,
        tracks_unscanned: dec.u64()?,
        pairs_chord: dec.u64()?,
        candidates: dec.u64()?,
        pairs_skipped_vertical: dec.u64()?,
        candidates_dropped: dec.u64()?,
        evaluated: dec.u64()?,
        not_evaluated: dec.u64()?,
        eval_failed: dec.u64()?,
        ahead_pairs: dec.u64()?,
        ahead_stepped: dec.u64()?,
        ahead_work: dec.u64()?,
        not_looked_ahead: dec.u64()?,
        ground_excluded: dec.u64()?,
        beyond_reach: dec.u64()?,
        alt_unknown_pairs: dec.u64()?,
        in_conflict: dec.u64()?,
        suppressed: dec.u64()?,
        untracked_pairs: dec.u64()?,
        suppressions_dropped: dec.u64()?,
        control_lookup_refused: dec.u64()?,
        opened: dec.u64()?,
        closed: dec.u64()?,
        ground_closed: dec.u64()?,
        open_dropped: dec.u64()?,
        open_evicted: dec.u64()?,
        alt_lost: dec.u64()?,
        alt_lost_dropped: dec.u64()?,
        alerts_dropped: dec.u64()?,
        net_refused: dec.u64()?,
        rate_unknown_pairs: dec.u64()?,
        rows_lost_upstream: dec.u64()?,
        finish_dropped: dec.u64()?,
        count_overflow: dec.bool()?,
    })
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
