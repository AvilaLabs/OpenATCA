//! The tracker as bytes, and as a copy. [`tracker_encode`] writes everything that decides what
//! the tracker does next, floats by their bits; [`tracker_decode`] reads it into a tracker made
//! by [`tracker_new`] for the caller's configuration and rebuilds the rest. Every type is taken
//! apart with no `..`, so a new field does not compile until it is written here or named as
//! rebuilt. Bytes that do not fit the configuration's tables are refused by field name.

use core::ops::RangeInclusive;

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::*;
use crate::filter::state::{
    stored_filter_decode, stored_filter_encode, vfilter_decode, vfilter_encode,
};
use crate::flood::{flood_decode, flood_encode};
use crate::hfilter::HModel;
use crate::time_gate::{gate_decode, gate_encode};

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn tracker_checkpoint(t: &Tracker) -> Option<Tracker> {
    Some(Tracker {
        cfg: t.cfg,
        stats: t.stats,
        log: crate::types::log_checkpoint(&t.log)?,
        clock_ns: t.clock_ns,
        gate: t.gate,
        flood: t.flood,
        held: crate::checkpoint_vec(&t.held, t.held.len())?,
        held_n: t.held_n,
        newest_update_ns: t.newest_update_ns,
        next_tick_ns: t.next_tick_ns,
        high: t.high,
        active: t.active,
        shadow_skipped: t.shadow_skipped,
        shadow_full: t.shadow_full,
        shadow_check: t.shadow_check,
        shadow_checked: t.shadow_checked,
        shadow_mismatches: t.shadow_mismatches,
        key: crate::checkpoint_vec(&t.key, t.key.len())?,
        ident: crate::checkpoint_vec(&t.ident, t.ident.len())?,
        ident_ns: crate::checkpoint_vec(&t.ident_ns, t.ident_ns.len())?,
        ident_conflict: crate::checkpoint_vec(&t.ident_conflict, t.ident_conflict.len())?,
        state: crate::checkpoint_vec(&t.state, t.state.len())?,
        confirmed: t.confirmed.clone(),
        confirmed_n: t.confirmed_n,
        first_ns: crate::checkpoint_vec(&t.first_ns, t.first_ns.len())?,
        confirmed_ns: crate::checkpoint_vec(&t.confirmed_ns, t.confirmed_ns.len())?,
        last_ns: crate::checkpoint_vec(&t.last_ns, t.last_ns.len())?,
        disagree_until_ns: crate::checkpoint_vec(&t.disagree_until_ns, t.disagree_until_ns.len())?,
        code_conflict: crate::checkpoint_vec(&t.code_conflict, t.code_conflict.len())?,
        heard: crate::checkpoint_vec(&t.heard, t.heard.len())?,
        expected_ns: crate::checkpoint_vec(&t.expected_ns, t.expected_ns.len())?,
        updates: crate::checkpoint_vec(&t.updates, t.updates.len())?,
        hits: crate::checkpoint_vec(&t.hits, t.hits.len())?,
        cur: crate::checkpoint_vec(&t.cur, t.cfg.max_tracks)?,
        ring_len: crate::checkpoint_vec(&t.ring_len, t.ring_len.len())?,
        ring_head: crate::checkpoint_vec(&t.ring_head, t.ring_head.len())?,
        cat: crate::checkpoint_vec(&t.cat, t.cat.len())?,
        anchor: crate::checkpoint_vec(&t.anchor, t.cfg.max_tracks)?,
        ring_m: crate::checkpoint_vec(&t.ring_m, t.cfg.max_tracks * RING_DEPTH)?,
        mv_on: crate::checkpoint_vec(&t.mv_on, t.mv_on.len())?,
        mv_start_ns: crate::checkpoint_vec(&t.mv_start_ns, t.mv_start_ns.len())?,
        mv_first_ns: crate::checkpoint_vec(&t.mv_first_ns, t.mv_first_ns.len())?,
        mv_first_sens: crate::checkpoint_vec(&t.mv_first_sens, t.mv_first_sens.len())?,
        mv_old_vote_ns: crate::checkpoint_vec(&t.mv_old_vote_ns, t.mv_old_vote_ns.len())?,
        mv_resync_until_ns: crate::checkpoint_vec(
            &t.mv_resync_until_ns,
            t.mv_resync_until_ns.len(),
        )?,
        mv_snap: crate::checkpoint_vec(&t.mv_snap, t.mv_snap.len())?,
        snaps: crate::checkpoint_vec(&t.snaps, t.snap_pool)?,
        snap_free: crate::checkpoint_vec(&t.snap_free, t.snap_pool)?,
        snap_pool: t.snap_pool,
        mv_live: t.mv_live,
        hold_on: t.hold_on,
        free: crate::checkpoint_vec(&t.free, t.key.len())?,
        index: crate::checkpoint_vec(&t.index, t.index.len())?,
        mask: t.mask,
    })
}

/// Appends the counters of a tracker (also a session's copy of an earlier frame's).
pub fn tracker_stats_encode(stats: &TrackerStats, enc: &mut Enc) {
    let TrackerStats {
        refused,
        ended,
        nis_sum,
        nis_n,
        offered,
        ident_conflicts,
        applied,
        duplicates,
        late_window,
        late_ring,
        refiltered,
        replayed,
        jump_rejected,
        numerical_refused,
        resyncs,
        alt_rejected,
        alt_geometric_skipped,
        capacity_refused,
        started,
        confirmed,
        init_implausible,
        init_window_expired,
        init_window_extended,
        speed_implausible,
        moves_alt_restarted,
        ticks,
        ticks_skipped,
        rows_computed,
        rows_unrepresentable,
        rows_uncertain,
        nan_covariance,
        velocity_gated,
        time_held,
        time_steps,
        time_held_applied,
        time_steps_back,
        time_future_dropped,
        time_sensor_evicted,
        moves_unconfirmed,
        moves_confirmed,
        moves_rolled_back,
        moves_undecided,
        moves_decision_rejected,
        moves_late,
        moves_rollback_lost_late,
        moves_abandoned_ended,
        moves_abandoned_restarted,
        moves_abandoned_resync,
        moves_abandoned_demoted,
        moves_old_path_votes,
        moves_old_path_unpredictable,
        moves_resync_marked,
        move_no_snapshot,
        move_widen_failed,
        moves_internal_refused,
        moves_peak_active,
        pool_refused,
        flood_held,
        flood_bypassed,
    } = stats;
    for value in refused.iter().chain(ended) {
        enc.u64(*value);
    }
    enc.f64(*nis_sum);
    enc.u64(*nis_n);
    for value in [
        offered,
        ident_conflicts,
        applied,
        duplicates,
        late_window,
        late_ring,
        refiltered,
        replayed,
        jump_rejected,
        numerical_refused,
        resyncs,
        alt_rejected,
        alt_geometric_skipped,
        capacity_refused,
        started,
        confirmed,
        init_implausible,
        init_window_expired,
        init_window_extended,
        speed_implausible,
        moves_alt_restarted,
        ticks,
        ticks_skipped,
        rows_computed,
        rows_unrepresentable,
        rows_uncertain,
        nan_covariance,
        velocity_gated,
        time_held,
        time_steps,
        time_held_applied,
        time_steps_back,
        time_future_dropped,
        time_sensor_evicted,
        moves_unconfirmed,
        moves_confirmed,
        moves_rolled_back,
        moves_undecided,
        moves_decision_rejected,
        moves_late,
        moves_rollback_lost_late,
        moves_abandoned_ended,
        moves_abandoned_restarted,
        moves_abandoned_resync,
        moves_abandoned_demoted,
        moves_old_path_votes,
        moves_old_path_unpredictable,
        moves_resync_marked,
        move_no_snapshot,
        move_widen_failed,
        moves_internal_refused,
        moves_peak_active,
        pool_refused,
        flood_held,
        flood_bypassed,
    ] {
        enc.u64(*value);
    }
}

/// Reads what [`tracker_stats_encode`] wrote.
pub fn tracker_stats_decode(dec: &mut Dec<'_>) -> Result<TrackerStats, CodecError> {
    Ok(TrackerStats {
        refused: dec.u64s()?,
        ended: dec.u64s()?,
        nis_sum: dec.f64()?,
        nis_n: dec.u64()?,
        offered: dec.u64()?,
        ident_conflicts: dec.u64()?,
        applied: dec.u64()?,
        duplicates: dec.u64()?,
        late_window: dec.u64()?,
        late_ring: dec.u64()?,
        refiltered: dec.u64()?,
        replayed: dec.u64()?,
        jump_rejected: dec.u64()?,
        numerical_refused: dec.u64()?,
        resyncs: dec.u64()?,
        alt_rejected: dec.u64()?,
        alt_geometric_skipped: dec.u64()?,
        capacity_refused: dec.u64()?,
        started: dec.u64()?,
        confirmed: dec.u64()?,
        init_implausible: dec.u64()?,
        init_window_expired: dec.u64()?,
        init_window_extended: dec.u64()?,
        speed_implausible: dec.u64()?,
        moves_alt_restarted: dec.u64()?,
        ticks: dec.u64()?,
        ticks_skipped: dec.u64()?,
        rows_computed: dec.u64()?,
        rows_unrepresentable: dec.u64()?,
        rows_uncertain: dec.u64()?,
        nan_covariance: dec.u64()?,
        velocity_gated: dec.u64()?,
        time_held: dec.u64()?,
        time_steps: dec.u64()?,
        time_held_applied: dec.u64()?,
        time_steps_back: dec.u64()?,
        time_future_dropped: dec.u64()?,
        time_sensor_evicted: dec.u64()?,
        moves_unconfirmed: dec.u64()?,
        moves_confirmed: dec.u64()?,
        moves_rolled_back: dec.u64()?,
        moves_undecided: dec.u64()?,
        moves_decision_rejected: dec.u64()?,
        moves_late: dec.u64()?,
        moves_rollback_lost_late: dec.u64()?,
        moves_abandoned_ended: dec.u64()?,
        moves_abandoned_restarted: dec.u64()?,
        moves_abandoned_resync: dec.u64()?,
        moves_abandoned_demoted: dec.u64()?,
        moves_old_path_votes: dec.u64()?,
        moves_old_path_unpredictable: dec.u64()?,
        moves_resync_marked: dec.u64()?,
        move_no_snapshot: dec.u64()?,
        move_widen_failed: dec.u64()?,
        moves_internal_refused: dec.u64()?,
        moves_peak_active: dec.u64()?,
        pool_refused: dec.u64()?,
        flood_held: dec.u64()?,
        flood_bypassed: dec.u64()?,
    })
}

/// Writes `column`: its length, then each value.
fn column_encode<T: Copy>(enc: &mut Enc, column: &[T], one: impl Fn(&mut Enc, T)) {
    enc.usize(column.len());
    for value in column {
        one(enc, *value);
    }
}

/// Reads a column into `into`, in the room `into` already has: a length outside `allowed` is
/// refused as `field`.
fn column_decode<'a, T>(
    dec: &mut Dec<'a>,
    into: &mut Vec<T>,
    allowed: RangeInclusive<usize>,
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<(), CodecError> {
    let len = dec.usize()?;
    if !allowed.contains(&len) {
        return Err(CodecError::BadValue(field));
    }
    into.clear();
    for _ in 0..len {
        into.push(one(dec)?);
    }
    Ok(())
}

fn filter_encode(f: &Filter, enc: &mut Enc) {
    let Filter {
        h,
        v,
        t_ns,
        lat_e7,
        lon_e7,
        trig,
        rej_t_ns,
        rej_lat_e7,
        rej_lon_e7,
        rej_h,
        rej_v,
        has_alt,
        last_baro_alt_ft,
        last_baro_t_ns,
        last_baro_quant_ft,
        h_mode,
        rej_c,
        reacq,
    } = f;
    let HFilter { m, mu } = h;
    for model in m {
        let HModel { x, p } = model;
        for value in x.iter().chain(p.iter().flatten()) {
            enc.f64(*value);
        }
    }
    for value in mu.iter().chain(trig) {
        enc.f64(*value);
    }
    vfilter_encode(v, enc);
    enc.i64(*t_ns);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.i64(*rej_t_ns);
    enc.i32(*rej_lat_e7);
    enc.i32(*rej_lon_e7);
    enc.u8(*rej_h);
    enc.u8(*rej_v);
    enc.u8(*has_alt);
    enc.i32(*last_baro_alt_ft);
    enc.i64(*last_baro_t_ns);
    enc.u16(*last_baro_quant_ft);
    enc.u8(*h_mode);
    enc.u8(*rej_c);
    enc.u8(*reacq);
}

fn filter_decode(dec: &mut Dec<'_>) -> Result<Filter, CodecError> {
    let mut model = || {
        let x = dec.f64s()?;
        let mut p = [[0.0; 5]; 5];
        for row in &mut p {
            *row = dec.f64s()?;
        }
        Ok::<_, CodecError>(HModel { x, p })
    };
    let m = [model()?, model()?];
    let mu = dec.f64s()?;
    let trig = dec.f64s()?;
    Ok(Filter {
        h: HFilter { m, mu },
        trig,
        v: vfilter_decode(dec)?,
        t_ns: dec.i64()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        rej_t_ns: dec.i64()?,
        rej_lat_e7: dec.i32()?,
        rej_lon_e7: dec.i32()?,
        rej_h: dec.u8()?,
        rej_v: dec.u8()?,
        has_alt: dec.u8()?,
        last_baro_alt_ft: dec.i32()?,
        last_baro_t_ns: dec.i64()?,
        last_baro_quant_ft: dec.u16()?,
        h_mode: dec.u8()?,
        rej_c: dec.u8()?,
        reacq: dec.u8()?,
    })
}

/// Appends a report, for a layer above that holds reports of its own.
pub fn measurement_encode(m: &Measurement, enc: &mut Enc) {
    let Measurement {
        toa_ns,
        pos_cov_m2,
        vel_cov_m2s2,
        vel_east_mps,
        vel_north_mps,
        lat_e7,
        lon_e7,
        alt_ft,
        vrate_fpm,
        addr,
        alt_quant_ft,
        sensor,
        ident,
        flags,
        category,
        vel_lag_s,
    } = m;
    enc.i64(*toa_ns);
    for value in pos_cov_m2.iter().chain(vel_cov_m2s2) {
        enc.f32(*value);
    }
    enc.f32(*vel_east_mps);
    enc.f32(*vel_north_mps);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.i32(*alt_ft);
    enc.i32(*vrate_fpm);
    enc.u32(*addr);
    enc.u16(*alt_quant_ft);
    enc.u16(*sensor);
    enc.u16(*ident);
    enc.u8(*flags);
    enc.u8(*category);
    enc.f32(*vel_lag_s);
}

/// Reads what [`measurement_encode`] wrote.
///
/// # Errors
/// The bytes end before the report does.
pub fn measurement_decode(dec: &mut Dec<'_>) -> Result<Measurement, CodecError> {
    Ok(Measurement {
        toa_ns: dec.i64()?,
        pos_cov_m2: dec.f32s()?,
        vel_cov_m2s2: dec.f32s()?,
        vel_east_mps: dec.f32()?,
        vel_north_mps: dec.f32()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        alt_ft: dec.i32()?,
        vrate_fpm: dec.i32()?,
        addr: dec.u32()?,
        alt_quant_ft: dec.u16()?,
        sensor: dec.u16()?,
        ident: dec.u16()?,
        flags: dec.u8()?,
        category: dec.u8()?,
        vel_lag_s: dec.f32()?,
    })
}

fn category_encode(c: CategoryState, enc: &mut Enc) {
    let CategoryState {
        trusted,
        cand,
        cand_n,
    } = c;
    enc.u8(trusted);
    enc.u8(cand);
    enc.u32(cand_n);
}

fn category_decode(dec: &mut Dec<'_>) -> Result<CategoryState, CodecError> {
    Ok(CategoryState {
        trusted: dec.u8()?,
        cand: dec.u8()?,
        cand_n: dec.u32()?,
    })
}

fn snap_encode(s: &TrackSnap, enc: &mut Enc) {
    let TrackSnap {
        cur,
        anchor,
        ring,
        first_ns,
        confirmed_ns,
        last_ns,
        cat,
        updates,
        state,
        hits,
        ring_len,
        ring_head,
    } = s;
    filter_encode(cur, enc);
    filter_encode(anchor, enc);
    for m in ring {
        measurement_encode(m, enc);
    }
    enc.i64(*first_ns);
    enc.i64(*confirmed_ns);
    enc.i64(*last_ns);
    category_encode(*cat, enc);
    enc.u32(*updates);
    enc.u8(*state);
    enc.u8(*hits);
    enc.u8(*ring_len);
    enc.u8(*ring_head);
}

fn snap_decode(dec: &mut Dec<'_>) -> Result<TrackSnap, CodecError> {
    let cur = filter_decode(dec)?;
    let anchor = filter_decode(dec)?;
    let mut ring = [blank_measurement(); RING_DEPTH];
    for m in &mut ring {
        *m = measurement_decode(dec)?;
    }
    let snap = TrackSnap {
        cur,
        anchor,
        ring,
        first_ns: dec.i64()?,
        confirmed_ns: dec.i64()?,
        last_ns: dec.i64()?,
        cat: category_decode(dec)?,
        updates: dec.u32()?,
        state: dec.u8()?,
        hits: dec.u8()?,
        ring_len: dec.u8()?,
        ring_head: dec.u8()?,
    };
    refuse_unless(snap.state <= CONFIRMED, "snaps.state")?;
    refuse_unless(usize::from(snap.ring_len) <= RING_DEPTH, "snaps.ring_len")?;
    refuse_unless(usize::from(snap.ring_head) < RING_DEPTH, "snaps.ring_head")?;
    Ok(snap)
}

fn log_encode(log: &TrackLog, enc: &mut Enc) {
    let TrackLog {
        capacity,
        overflow,
        addr,
        first_ns,
        confirmed_ns,
        last_ns,
        updates,
        reason,
    } = log;
    enc.usize(*capacity);
    enc.u64(*overflow);
    column_encode(enc, addr, Enc::u32);
    column_encode(enc, first_ns, Enc::i64);
    column_encode(enc, confirmed_ns, Enc::i64);
    column_encode(enc, last_ns, Enc::i64);
    column_encode(enc, updates, Enc::u32);
    column_encode(enc, reason, Enc::u8);
}

fn log_decode(log: &mut TrackLog, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.usize()? == log.capacity, "log.capacity")?;
    log.overflow = dec.u64()?;
    column_decode(dec, &mut log.addr, 0..=log.capacity, "log.addr", Dec::u32)?;
    let n = log.addr.len();
    let n = n..=n;
    column_decode(dec, &mut log.first_ns, n.clone(), "log.first_ns", Dec::i64)?;
    column_decode(
        dec,
        &mut log.confirmed_ns,
        n.clone(),
        "log.confirmed_ns",
        Dec::i64,
    )?;
    column_decode(dec, &mut log.last_ns, n.clone(), "log.last_ns", Dec::i64)?;
    column_decode(dec, &mut log.updates, n.clone(), "log.updates", Dec::u32)?;
    column_decode(dec, &mut log.reason, n, "log.reason", Dec::u8)
}

/// What was last heard of a track's velocity.
fn heard_encode(h: &Heard, enc: &mut Enc) {
    let Heard {
        t_ns,
        rate,
        east,
        north,
    } = *h;
    enc.i64(t_ns);
    enc.f32(rate);
    enc.u16(east as u16);
    enc.u16(north as u16);
}

fn heard_decode(dec: &mut Dec<'_>) -> Result<Heard, CodecError> {
    Ok(Heard {
        t_ns: dec.i64()?,
        rate: dec.f32()?,
        east: dec.u16()? as i16,
        north: dec.u16()? as i16,
    })
}

/// Appends the tracker's state. Not written: the configuration, which the reader is given, and
/// what the state column and the keys say again (the key index and the list of confirmed slots).
pub fn tracker_encode(t: &Tracker, enc: &mut Enc) {
    let Tracker {
        // The caller gives it to the reader.
        cfg: _,
        stats,
        log,
        clock_ns,
        gate,
        flood,
        held,
        held_n,
        newest_update_ns,
        next_tick_ns,
        high,
        active,
        shadow_skipped,
        shadow_full,
        shadow_check,
        shadow_checked,
        shadow_mismatches,
        key,
        ident,
        ident_ns,
        ident_conflict,
        state,
        // Rebuilt from `state`.
        confirmed: _,
        confirmed_n: _,
        first_ns,
        confirmed_ns,
        last_ns,
        disagree_until_ns,
        code_conflict,
        heard,
        expected_ns,
        updates,
        hits,
        cur,
        ring_len,
        ring_head,
        cat,
        anchor,
        ring_m,
        mv_on,
        mv_start_ns,
        mv_first_ns,
        mv_first_sens,
        mv_old_vote_ns,
        mv_resync_until_ns,
        mv_snap,
        snaps,
        snap_free,
        snap_pool,
        mv_live,
        hold_on,
        free,
        // Rebuilt from `key` and `state`. Where a key lies in it can differ from the written
        // tracker's (that follows the order of starts and ends); what a lookup finds cannot.
        index: _,
        // The configuration's.
        mask: _,
    } = t;
    tracker_stats_encode(stats, enc);
    log_encode(log, enc);
    enc.i64(*clock_ns);
    gate_encode(gate, enc);
    flood_encode(flood, enc);
    column_encode(enc, held, |e, m| measurement_encode(&m, e));
    enc.usize(*held_n);
    enc.i64(*newest_update_ns);
    enc.i64(*next_tick_ns);
    enc.usize(*high);
    enc.usize(*active);
    enc.u64(*shadow_skipped);
    enc.u64(*shadow_full);
    enc.bool(*shadow_check);
    enc.u64(*shadow_checked);
    enc.u64(*shadow_mismatches);
    column_encode(enc, key, Enc::u32);
    column_encode(enc, ident, Enc::u16);
    column_encode(enc, ident_ns, Enc::i64);
    column_encode(enc, ident_conflict, Enc::u8);
    column_encode(enc, state, Enc::u8);
    column_encode(enc, first_ns, Enc::i64);
    column_encode(enc, confirmed_ns, Enc::i64);
    column_encode(enc, last_ns, Enc::i64);
    column_encode(enc, disagree_until_ns, Enc::i64);
    column_encode(enc, code_conflict, Enc::u8);
    column_encode(enc, heard, |e, h| heard_encode(&h, e));
    column_encode(enc, expected_ns, Enc::i64);
    column_encode(enc, updates, Enc::u32);
    column_encode(enc, hits, Enc::u8);
    column_encode(enc, cur, |e, f| stored_filter_encode(&f, e));
    column_encode(enc, ring_len, Enc::u8);
    column_encode(enc, ring_head, Enc::u8);
    column_encode(enc, cat, |e, c| category_encode(c, e));
    column_encode(enc, anchor, |e, f| stored_filter_encode(&f, e));
    column_encode(enc, ring_m, |e, m| measurement_encode(&m, e));
    column_encode(enc, mv_on, Enc::u8);
    column_encode(enc, mv_start_ns, Enc::i64);
    column_encode(enc, mv_first_ns, Enc::i64);
    column_encode(enc, mv_first_sens, Enc::u16);
    column_encode(enc, mv_old_vote_ns, Enc::i64);
    column_encode(enc, mv_resync_until_ns, Enc::i64);
    column_encode(enc, mv_snap, Enc::u32);
    column_encode(enc, snaps, |e, s| snap_encode(&s, e));
    column_encode(enc, snap_free, Enc::u32);
    enc.usize(*snap_pool);
    enc.usize(*mv_live);
    enc.bool(*hold_on);
    column_encode(enc, free, Enc::u32);
}

/// The tracker [`tracker_encode`] wrote, for the configuration it was written under. It does in
/// every later call what the written one does. The caller checks that nothing follows it
/// ([`Dec::finish`]) where nothing should.
pub fn tracker_decode(cfg: &TrackerConfig, dec: &mut Dec<'_>) -> Result<Tracker, CodecError> {
    let mut t = tracker_new(cfg).map_err(|_| CodecError::BadValue("config"))?;
    let n = cfg.max_tracks;
    t.stats = tracker_stats_decode(dec)?;
    log_decode(&mut t.log, dec)?;
    t.clock_ns = dec.i64()?;
    t.gate = gate_decode(dec)?;
    t.flood = flood_decode(dec)?;
    let held = RUN_BUF..=RUN_BUF;
    column_decode(dec, &mut t.held, held, "held", measurement_decode)?;
    t.held_n = dec.usize()?;
    refuse_unless(t.held_n <= RUN_BUF, "held_n")?;
    t.newest_update_ns = dec.i64()?;
    t.next_tick_ns = dec.i64()?;
    t.high = dec.usize()?;
    refuse_unless(t.high <= n, "high")?;
    t.active = dec.usize()?;
    refuse_unless(t.active <= n, "active")?;
    t.shadow_skipped = dec.u64()?;
    t.shadow_full = dec.u64()?;
    t.shadow_check = dec.bool()?;
    t.shadow_checked = dec.u64()?;
    t.shadow_mismatches = dec.u64()?;
    columns_decode(&mut t, dec)?;
    check_slots(&t)?;
    rebuild(&mut t);
    Ok(t)
}

/// The per-track columns, the pool of rollback snapshots and the free slots.
fn columns_decode(t: &mut Tracker, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let n = t.cfg.max_tracks;
    let all = n..=n;
    let used = t.high..=t.high;
    let ring = t.high * RING_DEPTH..=t.high * RING_DEPTH;
    column_decode(dec, &mut t.key, all.clone(), "key", Dec::u32)?;
    column_decode(dec, &mut t.ident, all.clone(), "ident", Dec::u16)?;
    column_decode(dec, &mut t.ident_ns, all.clone(), "ident_ns", Dec::i64)?;
    column_decode(
        dec,
        &mut t.ident_conflict,
        all.clone(),
        "ident_conflict",
        Dec::u8,
    )?;
    column_decode(dec, &mut t.state, all.clone(), "state", Dec::u8)?;
    column_decode(dec, &mut t.first_ns, all.clone(), "first_ns", Dec::i64)?;
    column_decode(
        dec,
        &mut t.confirmed_ns,
        all.clone(),
        "confirmed_ns",
        Dec::i64,
    )?;
    column_decode(dec, &mut t.last_ns, all.clone(), "last_ns", Dec::i64)?;
    let marked = &mut t.disagree_until_ns;
    column_decode(dec, marked, all.clone(), "disagree_until_ns", Dec::i64)?;
    column_decode(
        dec,
        &mut t.code_conflict,
        all.clone(),
        "code_conflict",
        Dec::u8,
    )?;
    column_decode(dec, &mut t.heard, all.clone(), "heard", heard_decode)?;
    column_decode(
        dec,
        &mut t.expected_ns,
        all.clone(),
        "expected_ns",
        Dec::i64,
    )?;
    column_decode(dec, &mut t.updates, all.clone(), "updates", Dec::u32)?;
    column_decode(dec, &mut t.hits, all.clone(), "hits", Dec::u8)?;
    column_decode(dec, &mut t.cur, used.clone(), "cur", stored_filter_decode)?;
    column_decode(dec, &mut t.ring_len, all.clone(), "ring_len", Dec::u8)?;
    column_decode(dec, &mut t.ring_head, all.clone(), "ring_head", Dec::u8)?;
    column_decode(dec, &mut t.cat, all.clone(), "cat", category_decode)?;
    column_decode(dec, &mut t.anchor, used, "anchor", stored_filter_decode)?;
    column_decode(dec, &mut t.ring_m, ring, "ring_m", measurement_decode)?;
    column_decode(dec, &mut t.mv_on, all.clone(), "mv_on", Dec::u8)?;
    column_decode(
        dec,
        &mut t.mv_start_ns,
        all.clone(),
        "mv_start_ns",
        Dec::i64,
    )?;
    column_decode(
        dec,
        &mut t.mv_first_ns,
        all.clone(),
        "mv_first_ns",
        Dec::i64,
    )?;
    column_decode(
        dec,
        &mut t.mv_first_sens,
        all.clone(),
        "mv_first_sens",
        Dec::u16,
    )?;
    let votes = &mut t.mv_old_vote_ns;
    column_decode(dec, votes, all.clone(), "mv_old_vote_ns", Dec::i64)?;
    let marked = &mut t.mv_resync_until_ns;
    column_decode(dec, marked, all.clone(), "mv_resync_until_ns", Dec::i64)?;
    column_decode(dec, &mut t.mv_snap, all, "mv_snap", Dec::u32)?;
    column_decode(dec, &mut t.snaps, 0..=t.snap_pool, "snaps", snap_decode)?;
    let issued = 0..=t.snaps.len();
    column_decode(dec, &mut t.snap_free, issued, "snap_free", Dec::u32)?;
    refuse_unless(dec.usize()? == t.snap_pool, "snap_pool")?;
    t.mv_live = dec.usize()?;
    refuse_unless(t.mv_live <= n, "mv_live")?;
    t.hold_on = dec.bool()?;
    column_decode(dec, &mut t.free, 0..=n, "free", Dec::u32)
}

/// Every slot, slot state, ring place and pool entry the columns name is one the tables have.
fn check_slots(t: &Tracker) -> Result<(), CodecError> {
    let states = t.state.iter().enumerate();
    for (slot, &state) in states {
        let ok = state == FREE || (state <= CONFIRMED && slot < t.high);
        refuse_unless(ok, "state")?;
    }
    let depth = |len: &u8| usize::from(*len) <= RING_DEPTH;
    refuse_unless(t.ring_len.iter().all(depth), "ring_len")?;
    let place = |head: &u8| usize::from(*head) < RING_DEPTH;
    refuse_unless(t.ring_head.iter().all(place), "ring_head")?;
    let issued = |i: u32| usize::try_from(i).is_ok_and(|i| i < t.snaps.len());
    let held = t.mv_snap.iter().all(|&i| i == NO_SNAP || issued(i));
    refuse_unless(held, "mv_snap")?;
    refuse_unless(t.snap_free.iter().all(|&i| issued(i)), "snap_free")?;
    let unused = |&slot: &u32| {
        let state = usize::try_from(slot).ok().and_then(|s| t.state.get(s));
        state == Some(&FREE)
    };
    refuse_unless(t.free.iter().all(unused), "free")
}

/// The key index and the confirmed list of a tracker just read, from its keys and slot states.
fn rebuild(t: &mut Tracker) {
    for slot in 0..t.high {
        let state = col(&t.state, slot, FREE);
        if state == FREE {
            continue;
        }
        let entry = slot as u32;
        index_insert(t, col(&t.key, slot, NO_ADDR), entry);
        if state == CONFIRMED {
            put(&mut t.confirmed, t.confirmed_n, entry);
            t.confirmed_n += 1;
        }
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
