//! The state of the net as bytes (OA-REG-153). [`msaw_encode`] writes what one cycle leaves for
//! the next, floats by their bits; [`msaw_decode`] reads it into a state made by
//! [`crate::msaw_new`] for the caller's configuration. Every type is taken apart with no `..`, so
//! a new field does not compile until it is written here or named as not written.

use oa_field_codec::{CodecError, Dec, Enc};

use crate::state::MsawState;
use crate::types::{Alert, CycleStats, FloorKind, Grade};

/// Appends the state of the net: the open alerts, the clock, the totals and the rows counted lost.
pub fn msaw_encode(st: &MsawState, enc: &mut Enc) {
    let MsawState {
        // The caller gives it to the reader.
        cfg: _,
        // Derived from the configuration by `msaw_new`.
        cidx: _,
        // Scratch: `msaw_plan` starts with `st.plan.clear()`, `st.points.clear()` and
        // `st.scratch.clear()`, and every evaluation follows its own plan.
        plan: _,
        points: _,
        scratch: _,
        open,
        last_ns,
        started,
        // Scratch: `msaw_plan` sets all three before the evaluation reads them.
        pending: _,
        pending_t: _,
        pending_refused: _,
        totals,
        lost_input,
    } = st;
    enc.usize(open.len());
    for alert in open {
        alert_encode(alert, enc);
    }
    enc.i64(*last_ns);
    enc.bool(*started);
    stats_encode(totals, enc);
    enc.u64(*lost_input);
}

/// Reads what [`msaw_encode`] wrote into a state new from [`crate::msaw_new`]. It does in every
/// later cycle what the written one does.
pub fn msaw_decode(st: &mut MsawState, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    st.open.clear();
    for _ in 0..dec.len(st.cfg.max_open, "msaw.open")? {
        st.open.push(alert_decode(dec)?);
    }
    st.last_ns = dec.i64()?;
    st.started = dec.bool()?;
    st.totals = stats_decode(dec)?;
    st.lost_input = dec.u64()?;
    Ok(())
}

fn time_encode(time: Option<i64>, enc: &mut Enc) {
    enc.bool(time.is_some());
    enc.i64(time.unwrap_or(0));
}

fn time_decode(dec: &mut Dec<'_>) -> Result<Option<i64>, CodecError> {
    let held = dec.bool()?;
    let time = dec.i64()?;
    Ok(held.then_some(time))
}

fn alert_encode(a: &Alert, enc: &mut Enc) {
    let Alert {
        addr,
        start_ns,
        end_ns,
        caution_ns,
        warning_ns,
        peak,
        lat_e7,
        lon_e7,
        alt_ft,
        vrate_fpm,
        speed_mps,
        worst_margin_ft,
        worst_floor_ft,
        worst_kind,
        worst_lat_e7,
        worst_lon_e7,
        worst_radius_m,
        worst_k,
        worst_ns,
        worst_flags,
        r95_m,
        vel_east_mps,
        vel_north_mps,
        ttv_min_s,
        track_deg,
        worst_kinds,
        cycles,
        flags,
        end_reason,
        protect_ns,
    } = a;
    enc.u32(*addr);
    enc.i64(*start_ns);
    enc.i64(*end_ns);
    time_encode(*caution_ns, enc);
    time_encode(*warning_ns, enc);
    enc.u8(*peak as u8);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.f32(*alt_ft);
    enc.f32(*vrate_fpm);
    enc.f32(*speed_mps);
    enc.f32(*worst_margin_ft);
    enc.i32(*worst_floor_ft);
    enc.u8(*worst_kind as u8);
    enc.i32(*worst_lat_e7);
    enc.i32(*worst_lon_e7);
    enc.f32(*worst_radius_m);
    enc.u8(*worst_k);
    enc.i64(*worst_ns);
    enc.u16(*worst_flags);
    enc.f32(*r95_m);
    enc.f32(*vel_east_mps);
    enc.f32(*vel_north_mps);
    enc.f32(*ttv_min_s);
    enc.raw(&i16::to_le_bytes(*track_deg));
    enc.u8(*worst_kinds);
    enc.u32(*cycles);
    enc.u16(*flags);
    enc.u8(*end_reason);
    enc.i64(*protect_ns);
}

fn grade_decode(dec: &mut Dec<'_>) -> Result<Grade, CodecError> {
    match dec.u8()? {
        1 => Ok(Grade::Caution),
        2 => Ok(Grade::Warning),
        tag => Err(CodecError::UnknownTag("msaw.grade", tag)),
    }
}

fn floor_decode(dec: &mut Dec<'_>) -> Result<FloorKind, CodecError> {
    match dec.u8()? {
        1 => Ok(FloorKind::Terrain),
        2 => Ok(FloorKind::Obstacle),
        3 => Ok(FloorKind::Mva),
        4 => Ok(FloorKind::Procedure),
        tag => Err(CodecError::UnknownTag("msaw.floor_kind", tag)),
    }
}

fn alert_decode(dec: &mut Dec<'_>) -> Result<Alert, CodecError> {
    Ok(Alert {
        addr: dec.u32()?,
        start_ns: dec.i64()?,
        end_ns: dec.i64()?,
        caution_ns: time_decode(dec)?,
        warning_ns: time_decode(dec)?,
        peak: grade_decode(dec)?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        alt_ft: dec.f32()?,
        vrate_fpm: dec.f32()?,
        speed_mps: dec.f32()?,
        worst_margin_ft: dec.f32()?,
        worst_floor_ft: dec.i32()?,
        worst_kind: floor_decode(dec)?,
        worst_lat_e7: dec.i32()?,
        worst_lon_e7: dec.i32()?,
        worst_radius_m: dec.f32()?,
        worst_k: dec.u8()?,
        worst_ns: dec.i64()?,
        worst_flags: dec.u16()?,
        r95_m: dec.f32()?,
        vel_east_mps: dec.f32()?,
        vel_north_mps: dec.f32()?,
        ttv_min_s: dec.f32()?,
        track_deg: i16::from_le_bytes(dec.arr()?),
        worst_kinds: dec.u8()?,
        cycles: dec.u32()?,
        flags: dec.u16()?,
        end_reason: dec.u8()?,
        protect_ns: dec.i64()?,
    })
}

fn stats_encode(stats: &CycleStats, enc: &mut Enc) {
    let CycleStats {
        cycles,
        out_of_order,
        rows,
        ground_excluded,
        ground_unknown,
        alt_missing,
        alt_stale,
        alt_extrapolated,
        alt_age_unknown,
        alt_loss,
        landings,
        rollout_points,
        rollout_off_runway,
        protection_lost,
        protection_lost_open,
        rate_unknown,
        rows_bad,
        rows_over_capacity,
        r95_held,
        wide,
        wide_degrade,
        rows_lost_upstream,
        over_budget,
        evaluated,
        qnh_missing,
        below_mva,
        no_coverage,
        violations,
        suppressed,
        opened,
        closed,
        open_full,
        open_full_caution,
        open_full_warning,
        alerts_dropped,
        skips_dropped,
        floor_mismatch,
        net_refused,
    } = stats;
    for value in [
        cycles,
        out_of_order,
        rows,
        ground_excluded,
        ground_unknown,
        alt_missing,
        alt_stale,
        alt_extrapolated,
        alt_age_unknown,
        alt_loss,
        landings,
        rollout_points,
        rollout_off_runway,
        protection_lost,
        protection_lost_open,
        rate_unknown,
        rows_bad,
        rows_over_capacity,
        r95_held,
        wide,
        wide_degrade,
        rows_lost_upstream,
        over_budget,
        evaluated,
        qnh_missing,
        below_mva,
        no_coverage,
        violations,
        suppressed,
        opened,
        closed,
        open_full,
        open_full_caution,
        open_full_warning,
        alerts_dropped,
        skips_dropped,
        floor_mismatch,
        net_refused,
    ] {
        enc.u64(*value);
    }
}

fn stats_decode(dec: &mut Dec<'_>) -> Result<CycleStats, CodecError> {
    Ok(CycleStats {
        cycles: dec.u64()?,
        out_of_order: dec.u64()?,
        rows: dec.u64()?,
        ground_excluded: dec.u64()?,
        ground_unknown: dec.u64()?,
        alt_missing: dec.u64()?,
        alt_stale: dec.u64()?,
        alt_extrapolated: dec.u64()?,
        alt_age_unknown: dec.u64()?,
        alt_loss: dec.u64()?,
        landings: dec.u64()?,
        rollout_points: dec.u64()?,
        rollout_off_runway: dec.u64()?,
        protection_lost: dec.u64()?,
        protection_lost_open: dec.u64()?,
        rate_unknown: dec.u64()?,
        rows_bad: dec.u64()?,
        rows_over_capacity: dec.u64()?,
        r95_held: dec.u64()?,
        wide: dec.u64()?,
        wide_degrade: dec.u64()?,
        rows_lost_upstream: dec.u64()?,
        over_budget: dec.u64()?,
        evaluated: dec.u64()?,
        qnh_missing: dec.u64()?,
        below_mva: dec.u64()?,
        no_coverage: dec.u64()?,
        violations: dec.u64()?,
        suppressed: dec.u64()?,
        opened: dec.u64()?,
        closed: dec.u64()?,
        open_full: dec.u64()?,
        open_full_caution: dec.u64()?,
        open_full_warning: dec.u64()?,
        alerts_dropped: dec.u64()?,
        skips_dropped: dec.u64()?,
        floor_mismatch: dec.u64()?,
        net_refused: dec.u64()?,
    })
}
