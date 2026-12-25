//! The fusion as bytes (OA-REG-158): everything a later report is judged by, read back into a
//! fusion made with the same configuration and sites and set the same way, which then does what
//! the written one would have done. What a run sets is compared and refused by name when it
//! differs. Shell.
//!
//! A refused read leaves the fusion partly read: it is thrown away, never run.

use super::*;
use crate::applied::{AppliedReport, ReportedAltitude, TrackChange};
use crate::fixed_map::TableKey;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_track_core::{measurement_decode, measurement_encode, tracker_decode, tracker_encode};

/// A value of the fusion's as bytes, read in the order it is written.
pub(super) trait Field: Sized {
    fn write(&self, enc: &mut Enc);
    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError>;
}

/// [`Field`] for a record, its fields in the order named. Writing takes the record apart with no
/// `..` and reading makes it, so a field left out does not compile.
macro_rules! record {
    ($t:ty { $($f:ident),* $(,)? }) => {
        impl Field for $t {
            fn write(&self, enc: &mut Enc) {
                let Self { $($f),* } = self;
                $($f.write(enc);)*
            }

            fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
                Ok(Self { $($f: Field::read(dec)?),* })
            }
        }
    };
}
pub(super) use record;

macro_rules! plain {
    ($($t:ident),*) => {$(
        impl Field for $t {
            fn write(&self, enc: &mut Enc) {
                enc.$t(*self);
            }

            fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
                dec.$t()
            }
        }
    )*};
}
plain!(u8, bool, u16, u32, i32, u64, i64, u128, f32, f64, usize);

impl<A: Field, B: Field> Field for (A, B) {
    fn write(&self, enc: &mut Enc) {
        self.0.write(enc);
        self.1.write(enc);
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        Ok((A::read(dec)?, B::read(dec)?))
    }
}

impl<A: Field, B: Field, C: Field, D: Field> Field for (A, B, C, D) {
    fn write(&self, enc: &mut Enc) {
        self.0.write(enc);
        self.1.write(enc);
        self.2.write(enc);
        self.3.write(enc);
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        Ok((A::read(dec)?, B::read(dec)?, C::read(dec)?, D::read(dec)?))
    }
}

impl<T: Field + Copy, const N: usize> Field for [T; N] {
    fn write(&self, enc: &mut Enc) {
        for item in self {
            item.write(enc);
        }
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        let mut items = [T::read(dec)?; N];
        for item in items.iter_mut().skip(1) {
            *item = T::read(dec)?;
        }
        Ok(items)
    }
}

impl<T: Field + Copy, const N: usize> Field for RadarStatsArray<T, N> {
    fn write(&self, enc: &mut Enc) {
        self.0.write(enc);
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        Ok(Self(Field::read(dec)?))
    }
}

/// Appends a list of at most `max`; a longer one, which the reader would not take, is refused.
pub(super) fn write_list<T: Field>(
    items: &[T],
    max: usize,
    field: &'static str,
    enc: &mut Enc,
) -> Result<(), CodecError> {
    refuse_unless(items.len() <= max, field)?;
    enc.usize(items.len());
    for item in items {
        item.write(enc);
    }
    Ok(())
}

/// Reads what [`write_list`] wrote into `items`, which keeps the room it was made with.
pub(super) fn read_list<T: Field>(
    items: &mut Vec<T>,
    max: usize,
    field: &'static str,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let n = dec.len(max, field)?;
    items.clear();
    for _ in 0..n {
        items.push(T::read(dec)?);
    }
    Ok(())
}

/// Reads a list written by [`write_list`] over one of the reader's, of the same length.
fn read_over<T: Field>(
    items: &mut [T],
    field: &'static str,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.len(items.len(), field)? == items.len(), field)?;
    for item in items {
        *item = T::read(dec)?;
    }
    Ok(())
}

/// Reads a value the run sets itself and refuses one that differs from the reader's.
pub(super) fn same<T: Field + PartialEq>(
    held: T,
    field: &'static str,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(T::read(dec)? == held, field)
}

/// Appends a table of at most `max_slots` slots, each entry with its slot.
pub(super) fn write_map<K, V>(
    map: &FixedMap<K, V>,
    max_slots: usize,
    field: &'static str,
    enc: &mut Enc,
) -> Result<(), CodecError>
where
    K: TableKey + Field,
    V: Field + Copy,
{
    map.encode_head(max_slots, field, enc)?;
    for (at, key, value) in map.placed() {
        at.write(enc);
        key.write(enc);
        value.write(enc);
    }
    Ok(())
}

fn read_map<K, V>(
    map: &mut FixedMap<K, V>,
    max_slots: usize,
    field: &'static str,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError>
where
    K: TableKey + Field,
    V: Field + Copy,
{
    for _ in 0..map.decode_head(max_slots, field, dec)? {
        let at = dec.usize()?;
        let key = K::read(dec)?;
        map.place(at, key, V::read(dec)?, field)?;
    }
    Ok(())
}

/// [`read_map`] for a table that never grows: the written one must have the reader's size.
pub(super) fn read_table<K, V>(
    map: &mut FixedMap<K, V>,
    field: &'static str,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError>
where
    K: TableKey + Field,
    V: Field + Copy,
{
    let slots = map.slot_count();
    read_map(map, slots, field, dec)?;
    refuse_unless(map.slot_count() == slots, field)
}

impl Field for Measurement {
    fn write(&self, enc: &mut Enc) {
        measurement_encode(self, enc);
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        measurement_decode(dec)
    }
}

/// [`Field`] for a record the core writes itself.
macro_rules! core_record {
    ($($t:ident),*) => {$(
        impl Field for $t {
            fn write(&self, enc: &mut Enc) {
                self.encode(enc);
            }

            fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
                $t::decode(dec)
            }
        }
    )*};
}
core_record!(TrackCodes, TrackSplit, SplitEvidence);

record! { RadarPlot { time_ns, range_m, az_deg, alt_ft, addr, label, mode_a, primary_only } }
record! { PendPlot { radar, plot } }
record! { Shed { cursor, now, prev } }
record! { HoldRun { run, bucket } }
record! { KeyInfo { last_adsb_ns, adsb_n, direct_n, high_integrity, code_mismatch } }
record! { Cand { radar, addr, n, first_scan, last_scan, meas, label } }
record! { RadarTrackRec { key, radar, physical_sensor_id, first_ns, confirm_ns } }
record! { RegSample {
    t_ns, range_m, range_sigma_m, az_deg, az_sigma_deg, used, resets, inconsistent,
} }
record! { AdoptRecord { t_ns, kind, radar_key, addr, radar, first_ns, confirm_ns } }
record! { TimeAlign { offset_s, samples, adsb_samples, shift_ns, anchored } }
record! { Untaken { radar, t_ns, range_m, az_deg } }
record! { ReportedAltitude { alt_ft, vrate_fpm } }
record! { AppliedReport { key, source, at_ns, lat_e7, lon_e7, low_quality, altitude } }
record! { RadarConversionRefusals { bad_site, bad_plot, no_height, no_convergence, unreachable } }
record! { GnnStats { components, single, solved, greedy_components, largest } }
record! { RadarInitStats {
    batches, plots, opening_work, retirement_requested, retirement_denied, work, pair_tests,
    capped_batches, refused_plots,
} }
record! { RadarAssociationStats {
    anonymous_offered, completed, incomplete, coarse_candidates_visited, exact_checks,
    accepted_pairs, capped_batches,
} }
record! { RejectCounts {
    used_unassigned, ignored_feeding, ignored_search_cap, used_held, used_unapplied,
    ignored_late, ignored_invalid, ignored_capacity, ignored_addressed, ignored_no_track_yet,
    ignored_no_track, ignored_lost_assignment, ignored_other_track, ignored_no_record,
    ignored_no_height, ignored_unusable, ignored_out_of_order, ignored_table_full, ended_runs,
    evidence_evicted, explained_runs, flag_cleared_explained, explain_cap_hit,
} }
// The counters decide nothing but the work measure of late buckets (`work_mark`); all are written,
// so that a fusion read back reports what one that never stopped would.
record! { FusionStats {
    adsb_in, adsb_address_refused, plots_in, plots_source_refused, plots_refused, late,
    pending_overflow, pending_displaced, pending_refused, pending_protected_refused,
    pending_emergency_lost, pending_plot_displaced, pending_plot_refused,
    pending_plot_protected_refused, pending_plot_emergency_lost, applied_hard, applied_assoc,
    held, unassigned, hard_no_track, prediction_refused, hard_mismatch, radar_disagree,
    code_conflict_onsets, code_conflict_slot_evicted, code_conflict_table_full, hard_extra,
    hold_evicted, held_forced, bucket_plot_overflow, bucket_plot_overflow_radar,
    bucket_work_capped, assoc_refused, coarse_visits, polar_index_work, polar_index_build_work,
    polar_index_query_work, polar_index_queries, polar_index_track_visits, pairs_tested,
    pairs_rejected_by_altitude, pairs_refused_speed, pairs_refused_coast, pairs_refused_code,
    pairs_refused_latched, plots_stale_key, pairs_gated, no_height_pairs,
    hard_conversion_refusals, pair_conversion_refusals, candidate_pair_conversion_refusals,
    addressed_init_conversion_refusals, anonymous_init_conversion_refusals, cand_started,
    cand_joined, cand_confirmed, cand_expired, cand_no_height, cand_capacity, track_refused,
    assign_log_overflow, forensics_overflow, forensics_pair_visits, forensics_plot_visits,
    forensics_metadata_writes, forensics_regret_work, forensics_regret_unavailable, gnn,
    reg_clamped, processed, adsb_late, adsb_scratch_lost, adsb_applied, adsb_unexplained,
    adsb_drill_dropped, plots_offer_refused, plots_late, plots_in_radar, plots_lost_radar,
    adsb_reopened, plots_reopened, adsb_superseded, plots_superseded, plots_superseded_radar,
    adsb_past_window, plots_past_window, late_work_peak, late_work_waits, late_waits_run,
    adsb_refused_room, plots_duplicate, plots_duplicate_radar, plots_repeated,
    plots_second_of_scan, plots_scratch_lost, plots_decided_apply, plots_decided_held,
    plots_decided_refused, plots_decided_mismatch, plots_decided_deferred,
    plots_decided_superseded, plots_decided_unassigned, plots_decided_unknown, plots_applied,
    plots_apply_unexplained, plots_drill_dropped, track_rec_overflow, keyinfo_overflow,
    scratch_full, pending_peak, bucket_pairs_peak, reg_history_full, tracks_at_sum,
    anon_plots_ungated, assoc_incomplete_batches, assoc_incomplete_deferred,
    assoc_refused_deferred, init_capped, init_tests, init_work, init_plots_refused,
    init_refusal_pass_visits, init_radar, association_radar, network_radars, network_units,
    network_bucket_tests_limit, network_polar_work_limit, network_init_work_limit,
    network_reg_history_per_source_limit, network_plot_scan_slots, network_fusion_owned_bytes,
    cands_live_max, assoc_runs, coarse_width_sum_m, coarse_width_max_m, buckets,
    cand_merged_on_confirm, cand_cancelled_by_track, confirm_gate_tests, cand_same_scan_kept,
    plot_scan_full, wide_tracks_sum, wide_full, init_visits, init_wide_full,
    stale_plots_skipped, adopt_taken, adopt_two_or_more, adopt_retired, adopt_scan_deferred,
    adopt_pair_full, adopt_log_full, adopt_renames_full, adopt_blocked, adopt_retire_refused,
    adopt_pairs_peak, adopt_renames_peak, adopt_log_peak,
} }

impl Field for AppliedSource {
    fn write(&self, enc: &mut Enc) {
        match *self {
            AppliedSource::Radar(n) => (0u8, n).write(enc),
            AppliedSource::Adsb(n) => (1u8, n).write(enc),
        }
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        match dec.u8()? {
            0 => Ok(AppliedSource::Radar(dec.u16()?)),
            1 => Ok(AppliedSource::Adsb(dec.u16()?)),
            tag => Err(CodecError::UnknownTag("applied source", tag)),
        }
    }
}

impl Field for TrackChange {
    fn write(&self, enc: &mut Enc) {
        match *self {
            TrackChange::Began { key, at_ns } => (0u8, key, at_ns, false).write(enc),
            TrackChange::Moved { key, at_ns } => (1u8, key, at_ns, false).write(enc),
            TrackChange::ClockStepped { back } => (2u8, 0u32, 0i64, back).write(enc),
            TrackChange::Plotted { key, at_ns } => (3u8, key, at_ns, false).write(enc),
            TrackChange::Taken {
                key,
                at_ns,
                altitude,
            } => {
                (4u8, key, at_ns, false).write(enc);
                altitude.write(enc);
            }
            TrackChange::Applied(report) => {
                (5u8, 0u32, 0i64, false).write(enc);
                report.write(enc);
            }
        }
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        let (tag, key, at_ns, back) = <(u8, u32, i64, bool)>::read(dec)?;
        Ok(match tag {
            0 => TrackChange::Began { key, at_ns },
            1 => TrackChange::Moved { key, at_ns },
            2 => TrackChange::ClockStepped { back },
            3 => TrackChange::Plotted { key, at_ns },
            4 => TrackChange::Taken {
                key,
                at_ns,
                altitude: Field::read(dec)?,
            },
            5 => TrackChange::Applied(Field::read(dec)?),
            tag => return Err(CodecError::UnknownTag("track change", tag)),
        })
    }
}

impl Field for CheckEvent {
    fn write(&self, enc: &mut Enc) {
        match *self {
            CheckEvent::Adsb(m) => {
                0u8.write(enc);
                m.write(enc);
            }
            CheckEvent::Plot {
                key,
                radar,
                how,
                plot,
            } => {
                (1u8, key, radar, how).write(enc);
                plot.write(enc);
            }
            CheckEvent::Lone { radar, plot } => {
                (2u8, radar).write(enc);
                plot.write(enc);
            }
        }
    }

    fn read(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        Ok(match dec.u8()? {
            0 => CheckEvent::Adsb(Field::read(dec)?),
            1 => CheckEvent::Plot {
                key: dec.u32()?,
                radar: dec.u16()?,
                how: dec.u8()?,
                plot: Field::read(dec)?,
            },
            2 => CheckEvent::Lone {
                radar: dec.u16()?,
                plot: Field::read(dec)?,
            },
            tag => return Err(CodecError::UnknownTag("check event", tag)),
        })
    }
}

/// Each column of a column table, all of at most `max` rows.
macro_rules! columns {
    (write $t:ident, $max:expr, $field:literal, $enc:ident; $($c:ident),*) => {
        $(write_list($c, $max, $field, $enc)?;)*
    };
    (read $t:expr, $max:expr, $field:literal, $dec:ident; $($c:ident),*) => {
        $(read_list(&mut $t.$c, $max, $field, $dec)?;)*
    };
}

fn write_logs(log: &AssignLog, rows: &AssocForensics, enc: &mut Enc) -> Result<(), CodecError> {
    let AssignLog {
        t_ns,
        key,
        label,
        radar,
        physical_sensor_id,
        how,
    } = log;
    columns!(write log, ASSIGN_LOG_MAX, "fusion.assign_log", enc;
        t_ns, key, label, radar, physical_sensor_id, how);
    #[rustfmt::skip]
    let AssocForensics {
        max_rows, t_ns, ordinal, plot_range_m, plot_az_deg, plot_alt_ft, plot_addr, label,
        plot_mode_a, radar, physical_sensor_id, action, selected_key, selected_cost,
        alternate_key, alternate_cost, ambiguous, hold_run, held, forced, component_size,
        solver_path, exclusion_regret, regret_status, incomplete, capped,
    } = rows;
    columns!(write rows, *max_rows, "fusion.forensics", enc;
        t_ns, ordinal, plot_range_m, plot_az_deg, plot_alt_ft, plot_addr, label, plot_mode_a,
        radar, physical_sensor_id, action, selected_key, selected_cost, alternate_key,
        alternate_cost, ambiguous, hold_run, held, forced, component_size, solver_path,
        exclusion_regret, regret_status, incomplete, capped);
    Ok(())
}

fn read_logs(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    columns!(read f.log, ASSIGN_LOG_MAX, "fusion.assign_log", dec;
        t_ns, key, label, radar, physical_sensor_id, how);
    let max = f.forensics.max_rows;
    columns!(read f.forensics, max, "fusion.forensics", dec;
        t_ns, ordinal, plot_range_m, plot_az_deg, plot_alt_ft, plot_addr, label, plot_mode_a,
        radar, physical_sensor_id, action, selected_key, selected_cost, alternate_key,
        alternate_cost, ambiguous, hold_run, held, forced, component_size, solver_path,
        exclusion_regret, regret_status, incomplete, capped);
    Ok(())
}

/// The configuration's values beside the tracker's, which its own reader takes.
fn config_bytes(cfg: &FusionConfig) -> Vec<u8> {
    let FusionConfig {
        tracker: _,
        bucket_ns,
        late_bound_ns,
        registration,
        assoc,
        hold_ambiguous,
        use_address,
        init_m,
        init_n,
        reg_ref_slots,
        log_assign,
        init_diagnostics,
        association_diagnostics,
        association_forensics,
    } = cfg;
    let mut enc = Enc::new();
    (*bucket_ns, *late_bound_ns).write(&mut enc);
    (*assoc, *init_m, *init_n, *reg_ref_slots).write(&mut enc);
    (*registration, *hold_ambiguous, *use_address, *log_assign).write(&mut enc);
    enc.bool(*init_diagnostics);
    enc.bool(*association_diagnostics);
    enc.bool(*association_forensics);
    enc.bytes
}

/// The network and each radar of it: the state's periods, ordinals and places are theirs.
fn write_sites(network_profile: bool, sites: &[RadarSite], enc: &mut Enc) {
    enc.bool(network_profile);
    enc.usize(sites.len());
    for site in sites {
        (site.sensor, site.period_ns).write(enc);
    }
}

/// Appends the fusion.
///
/// # Errors
/// A table holds more than a reader of the same configuration takes.
pub fn fusion_encode(f: &Fusion, enc: &mut Enc) -> Result<(), CodecError> {
    // A name with `_` is made from the configuration and the sites, or is filled inside the call
    // that reads it: the line says where.
    #[rustfmt::skip]
    let Fusion {
        cfg, tracker, sites, reg, reg_hist, reg_history_max, pending_max, reg_pub_ns, pend_adsb,
        seq_adsb, next_adsb, shed_adsb, pend_plots, seq_plots, next_plots, shed_plots,
        waiting_adsb, waiting_plots, hold_run, codes, code_apart, code_apart_refused, split,
        split_cals, plot_scan, history_forecasts, late_work_max, seen_plots, pend_min_bucket,
        keyinfo, adopt, time_align, cands, next_serial, stats, drill_every, drill_seen,
        network_profile, log, forensics, tracks, track_rec_max, done_bucket, check_events,
        applied_log, handoff,
        geoms: _,            // `radar_geom` of each site (`fusion_new_profile`)
        radar_plots_max: _,  // the profile's, as the next four
        pairs_max: _,
        bucket_pool_max: _,
        init_wide_max: _,
        hold_run_max: _,
        codes_max: _,
        bucket_tests_max: _,
        polar_work_max: _,
        wide_max: _,
        sort_a: _,           // `process_pending`: cleared before the queues are drained into it
        sort_p: _,           // the same
        ready_a: _,          // the same
        ready_p: _,          // the same
        spans: _,            // `group_plots_by_source`: each bucket begins with it
        bucket_plots: _,     // the same
        bucket_dec: _,       // the same
        workspaces: _,       // `associate_source`: each list cleared or resized before it is read
        evs: _,              // `process_bucket`: `evs.clear()`
        init_free: _,        // `initiate_candidates`: cleared before use, as the next six
        init_anon: _,
        cand_ix: _,
        init_reach: _,
        init_grid: _,        // `point_grid_build_budgeted` clears it
        init_wide: _,
        init_near: _,
        ended: _,            // `associate_bucket`: `ended_n = 0`, read only later in the bucket
        ended_n: _,
        assoc: _,            // every `gnn` and `nearest` call resets what it reads
        pairs_buf: _,        // cleared before each use, as the next six
        ms_buf: _,
        pairs_bufs: _,
        infos_bufs: _,
        grids: _,            // `polar_build` clears it
        cand_buf: _,
        cand_rank_buf: _,
        init_work_left: _,   // `reset_init_work`, before each unit's initiation
        init_capped_mask: _, // `process_bucket`: `fill(0)`
        snap: _,             // `snapshot_tracks`: `snap_valid = false`, then filled
        snap_ns: _,
        snap_valid: _,
        scratch: _,          // each replay clears it (`output_clear`)
        late: _,             // false between calls: `process_pending` puts it back
        #[cfg(test)]
        init_work_max: _,
        #[cfg(test)]
        brute_coarse: _,
        #[cfg(test)]
        prefilter_off: _,
    } = f;
    write_sites(*network_profile, sites, enc);
    enc.raw(&config_bytes(cfg));
    (*code_apart, *late_work_max).write(enc);
    tracker_encode(tracker, enc);

    for state in reg {
        state.encode(enc);
    }
    for history in reg_hist {
        write_list(history, *reg_history_max, "fusion.reg_history", enc)?;
    }
    write_list(reg_pub_ns, sites.len(), "fusion.sites", enc)?;

    write_list(pend_adsb, *pending_max, "fusion.pending_reports", enc)?;
    write_list(seq_adsb, *pending_max, "fusion.pending_reports", enc)?;
    write_list(pend_plots, *pending_max, "fusion.pending_plots", enc)?;
    write_list(seq_plots, *pending_max, "fusion.pending_plots", enc)?;
    (*next_adsb, *next_plots).write(enc);
    shed_adsb.write(enc);
    shed_plots.write(enc);
    waiting_adsb.write(enc);
    waiting_plots.write(enc);
    (*pend_min_bucket, *done_bucket).write(enc);

    write_map(hold_run, hold_run.slot_count(), "fusion.hold_run", enc)?;
    write_map(codes, codes.slot_count(), "fusion.codes", enc)?;
    code_apart_refused.write(enc);
    write_map(keyinfo, keyinfo.slot_count(), "fusion.keyinfo", enc)?;
    for scans in plot_scan {
        write_map(scans, scans.slot_count(), "fusion.plot_scan", enc)?;
    }
    let SeenPlots { slots, keys, next } = seen_plots;
    write_list(slots, slots.len(), "fusion.seen_plots", enc)?;
    write_list(keys, keys.len(), "fusion.seen_plots", enc)?;
    write_list(next, next.len(), "fusion.seen_plots", enc)?;

    enc.bool(split.is_some());
    if let Some(state) = split {
        write_split(state, enc)?;
    }
    split_cals.encode(enc);
    enc.bool(adopt.is_some());
    if let Some(state) = adopt {
        state.write(enc)?;
    }
    enc.bool(time_align.is_some());
    if let Some(state) = time_align {
        state.write(enc)?;
    }

    write_list(cands, MAX_CANDIDATES, "fusion.cands", enc)?;
    write_list(tracks, *track_rec_max, "fusion.radar_tracks", enc)?;
    next_serial.write(enc);
    stats.write(enc);
    history_forecasts.load(Ordering::Relaxed).write(enc);
    (*drill_every, *drill_seen).write(enc);
    write_logs(log, forensics, enc)?;

    enc.bool(check_events.is_some());
    if let Some(record) = check_events {
        record.write(enc)?;
    }
    enc.bool(applied_log.is_some());
    if let Some(record) = applied_log {
        record.write(enc)?;
    }
    enc.bool(handoff.is_some());
    if let Some(record) = handoff {
        record.write(enc)?;
    }
    Ok(())
}

fn write_split(state: &SplitState, enc: &mut Enc) -> Result<(), CodecError> {
    let SplitState {
        table,
        evidence,
        evidence_swept_at,
        flagged,
        // The profile's.
        records_max: _,
        swept_at,
        free_plots,
        onsets,
        onsets_evidence,
        no_height,
        evicted,
        table_full,
        freed_plots,
        sweeps,
        rejects,
    } = state;
    enc.bool(*free_plots);
    write_map(table, table.slot_count(), "fusion.split_table", enc)?;
    write_map(evidence, evidence_slots(), "fusion.split_evidence", enc)?;
    write_list(flagged, table.slot_count(), "fusion.split_flagged", enc)?;
    for count in [
        evidence_swept_at,
        swept_at,
        onsets,
        onsets_evidence,
        no_height,
        evicted,
        table_full,
        freed_plots,
        sweeps,
    ] {
        count.write(enc);
    }
    rejects.write(enc);
    Ok(())
}

fn read_split(state: &mut SplitState, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    same(state.free_plots, "fusion.split_free_plots", dec)?;
    read_table(&mut state.table, "fusion.split_table", dec)?;
    read_map(
        &mut state.evidence,
        evidence_slots(),
        "fusion.split_evidence",
        dec,
    )?;
    let slots = state.table.slot_count();
    read_list(&mut state.flagged, slots, "fusion.split_flagged", dec)?;
    for count in [
        &mut state.evidence_swept_at,
        &mut state.swept_at,
        &mut state.onsets,
        &mut state.onsets_evidence,
        &mut state.no_height,
        &mut state.evicted,
        &mut state.table_full,
        &mut state.freed_plots,
        &mut state.sweeps,
    ] {
        *count = dec.u64()?;
    }
    state.rejects = Field::read(dec)?;
    Ok(())
}

/// The slots of the table of rejected runs once it has grown (`evidence_table`).
fn evidence_slots() -> usize {
    SPLIT_EVIDENCE_MAX.saturating_mul(2)
}

/// What a fusion holds that is still under way, as counts: what a test of its state must have cut
/// through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FusionHeld {
    pub pending_reports: usize,
    pub pending_plots: usize,
    pub split_records: usize,
    pub rejected_runs: usize,
    pub adoption_pairs: usize,
    pub code_records: usize,
}

/// The counts of [`FusionHeld`].
pub fn fusion_held(f: &Fusion) -> FusionHeld {
    FusionHeld {
        pending_reports: f.pend_adsb.len(),
        pending_plots: f.pend_plots.len(),
        split_records: f.split.as_ref().map_or(0, |s| s.table.len()),
        rejected_runs: f.split.as_ref().map_or(0, |s| s.evidence.len()),
        adoption_pairs: f.adopt.as_ref().map_or(0, |a| a.waiting()),
        code_records: f.codes.len(),
    }
}

/// Reads what [`fusion_encode`] wrote into `f`, made with the same configuration and sites and
/// set the same way (code separation, radar split, address adoption, time alignment, records).
///
/// # Errors
/// The bytes do not fit `f`: the field is named. `f` is then partly read and must not be run.
pub fn fusion_decode(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    read_settings(f, dec)?;
    f.tracker = tracker_decode(&f.cfg.tracker, dec)?;
    for state in &mut f.reg {
        state.decode(dec)?;
    }
    for history in &mut f.reg_hist {
        read_list(history, f.reg_history_max, "fusion.reg_history", dec)?;
    }
    read_over(&mut f.reg_pub_ns, "fusion.sites", dec)?;
    read_queues(f, dec)?;
    read_tables(f, dec)?;
    read_tracks(f, dec)?;
    read_records(f, dec)
}

fn read_settings(f: &Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    same(f.network_profile, "fusion.profile", dec)?;
    same(f.sites.len(), "fusion.sites", dec)?;
    for site in &f.sites {
        same(site.sensor, "fusion.sensor", dec)?;
        same(site.period_ns, "fusion.radar_period", dec)?;
    }
    for byte in config_bytes(&f.cfg) {
        same(byte, "fusion.config", dec)?;
    }
    same(f.code_apart, "fusion.code_apart", dec)?;
    same(f.late_work_max, "fusion.late_work_max", dec)
}

fn read_queues(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let max = f.pending_max;
    read_list(&mut f.pend_adsb, max, "fusion.pending_reports", dec)?;
    read_list(&mut f.seq_adsb, max, "fusion.pending_reports", dec)?;
    refuse_unless(
        f.seq_adsb.len() == f.pend_adsb.len(),
        "fusion.pending_reports",
    )?;
    read_list(&mut f.pend_plots, max, "fusion.pending_plots", dec)?;
    read_list(&mut f.seq_plots, max, "fusion.pending_plots", dec)?;
    refuse_unless(
        f.seq_plots.len() == f.pend_plots.len(),
        "fusion.pending_plots",
    )?;
    let sites = f.sites.len();
    let known = f.pend_plots.iter().all(|p| usize::from(p.radar) < sites);
    refuse_unless(known, "fusion.plot_radar")?;
    (f.next_adsb, f.next_plots) = Field::read(dec)?;
    f.shed_adsb = Field::read(dec)?;
    f.shed_plots = Field::read(dec)?;
    f.waiting_adsb = Field::read(dec)?;
    f.waiting_plots = Field::read(dec)?;
    (f.pend_min_bucket, f.done_bucket) = Field::read(dec)?;
    Ok(())
}

fn read_tables(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    read_table(&mut f.hold_run, "fusion.hold_run", dec)?;
    read_table(&mut f.codes, "fusion.codes", dec)?;
    f.code_apart_refused = dec.u64()?;
    read_table(&mut f.keyinfo, "fusion.keyinfo", dec)?;
    for scans in &mut f.plot_scan {
        read_table(scans, "fusion.plot_scan", dec)?;
    }
    read_over(&mut f.seen_plots.slots, "fusion.seen_plots", dec)?;
    read_over(&mut f.seen_plots.keys, "fusion.seen_plots", dec)?;
    read_over(&mut f.seen_plots.next, "fusion.seen_plots", dec)?;
    let ways = f
        .seen_plots
        .next
        .iter()
        .all(|&way| usize::from(way) < SEEN_WAYS);
    refuse_unless(ways, "fusion.seen_way")
}

fn read_tracks(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    same(f.split.is_some(), "fusion.split", dec)?;
    if let Some(state) = f.split.as_mut() {
        read_split(state, dec)?;
    }
    f.split_cals.decode(dec)?;
    same(f.adopt.is_some(), "fusion.adopt", dec)?;
    if let Some(state) = f.adopt.as_mut() {
        state.read(dec)?;
    }
    same(f.time_align.is_some(), "fusion.time_align", dec)?;
    if let Some(state) = f.time_align.as_mut() {
        state.read(dec)?;
    }
    read_list(&mut f.cands, MAX_CANDIDATES, "fusion.cands", dec)?;
    let max = f.track_rec_max;
    read_list(&mut f.tracks, max, "fusion.radar_tracks", dec)?;
    let sites = f.sites.len();
    let known = |radar: u16| usize::from(radar) < sites;
    let whole = |c: &Cand| known(c.radar) && usize::from(c.n) <= c.meas.len();
    refuse_unless(f.cands.iter().all(whole), "fusion.cand_radar")?;
    let known = f.tracks.iter().all(|t| known(t.radar));
    refuse_unless(known, "fusion.track_radar")
}

fn read_records(f: &mut Fusion, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    f.next_serial = dec.u32()?;
    f.stats = Field::read(dec)?;
    f.history_forecasts.store(dec.u64()?, Ordering::Relaxed);
    (f.drill_every, f.drill_seen) = Field::read(dec)?;
    read_logs(f, dec)?;
    same(f.check_events.is_some(), "fusion.check_events", dec)?;
    if let Some(record) = f.check_events.as_mut() {
        record.read(dec)?;
    }
    same(f.applied_log.is_some(), "fusion.applied", dec)?;
    if let Some(record) = f.applied_log.as_mut() {
        record.read(dec)?;
    }
    same(f.handoff.is_some(), "fusion.handoff", dec)?;
    if let Some(record) = f.handoff.as_mut() {
        record.read(dec)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
