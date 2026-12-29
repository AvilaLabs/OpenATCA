//! The tracker's counts as a regional frame publishes them, and the account of tracks that the
//! safety nets or the scope may not have seen (RULESET S2: no aircraft or alert is removed
//! silently; S8: a partial input is never presented as complete).
//!
//! Every counter of [`TrackerStats`] is written to the frame index and the compact frame report,
//! cumulative and as the change since the previous frame. [`tracker_counters`] and
//! [`tracker_stats_delta`] name every field of the struct and no `..`, so a counter added to the
//! tracker stops this crate compiling until it is published here.

use crate::state_column::{column_decode, column_encode, text_decode, text_encode, MAX_STRIP_TEXT};
use crate::surveillance::SECOND_NS;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_track::{tracker_stats_decode, tracker_stats_encode};
use oa_track::{TrackerStats, END_DROPPED, END_NAMES, REFUSE_NAMES};
use std::collections::BTreeSet;

/// How long a lost alerting track stays on the status strip, ns: shown while its age is at most
/// this (the frame at exactly this age still shows it).
pub const ALERT_TRACK_LOST_SHOWN_NS: i64 = 10 * SECOND_NS;
/// The most lost alerting tracks held for the strip at once; one more replaces the oldest (every
/// one is still counted in `alerting_track_dropped`).
pub const MAX_LOST_ALERT_TRACKS: usize = 8;
/// The most distinct aircraft one frame names for the not-shown count; past it the frame counts
/// events instead (see [`NotShownBasis::Events`]).
pub const MAX_LOSS_ADDRESSES: usize = 4096;

/// The closing counts of a recorded hour: the rows at or above FL 290 judged with no RVSM
/// statement (OA-CA-008), then the tracker's counters.
pub(crate) fn push_final_counts(summary: &mut String, stats: &TrackerStats, rvsm_unknown: u64) {
    summary.push_str(&format!(
        "rvsm_unknown_rows_at_fl290_total\t{rvsm_unknown}\n"
    ));
    for (name, value) in tracker_counters(stats) {
        summary.push_str(&format!("tracker_final_{name}\t{value}\n"));
    }
}

/// Every counter of the tracker with its value, in a fixed order, as text. A7.2: cold, per frame.
pub fn tracker_counters(stats: &TrackerStats) -> Vec<(String, String)> {
    let TrackerStats {
        refused,
        ended,
        nis_sum,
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
        nis_n,
        pool_refused,
        flood_held,
        flood_bypassed,
    } = *stats;
    let scalars: Vec<(&str, u64)> = vec![
        ("offered", offered),
        ("ident_conflicts", ident_conflicts),
        ("applied", applied),
        ("duplicates", duplicates),
        ("late_window", late_window),
        ("late_ring", late_ring),
        ("refiltered", refiltered),
        ("replayed", replayed),
        ("jump_rejected", jump_rejected),
        ("numerical_refused", numerical_refused),
        ("resyncs", resyncs),
        ("alt_rejected", alt_rejected),
        ("alt_geometric_skipped", alt_geometric_skipped),
        ("capacity_refused", capacity_refused),
        ("started", started),
        ("confirmed", confirmed),
        ("init_implausible", init_implausible),
        ("init_window_expired", init_window_expired),
        ("init_window_extended", init_window_extended),
        ("speed_implausible", speed_implausible),
        ("moves_alt_restarted", moves_alt_restarted),
        ("ticks", ticks),
        ("ticks_skipped", ticks_skipped),
        ("rows_computed", rows_computed),
        ("rows_unrepresentable", rows_unrepresentable),
        ("rows_uncertain", rows_uncertain),
        ("nan_covariance", nan_covariance),
        ("velocity_gated", velocity_gated),
        ("time_held", time_held),
        ("time_steps", time_steps),
        ("time_held_applied", time_held_applied),
        ("time_steps_back", time_steps_back),
        ("time_future_dropped", time_future_dropped),
        ("time_sensor_evicted", time_sensor_evicted),
        ("moves_unconfirmed", moves_unconfirmed),
        ("moves_confirmed", moves_confirmed),
        ("moves_rolled_back", moves_rolled_back),
        ("moves_undecided", moves_undecided),
        ("moves_decision_rejected", moves_decision_rejected),
        ("moves_late", moves_late),
        ("moves_rollback_lost_late", moves_rollback_lost_late),
        ("moves_abandoned_ended", moves_abandoned_ended),
        ("moves_abandoned_restarted", moves_abandoned_restarted),
        ("moves_abandoned_resync", moves_abandoned_resync),
        ("moves_abandoned_demoted", moves_abandoned_demoted),
        ("moves_old_path_votes", moves_old_path_votes),
        ("moves_old_path_unpredictable", moves_old_path_unpredictable),
        ("moves_resync_marked", moves_resync_marked),
        ("move_no_snapshot", move_no_snapshot),
        ("move_widen_failed", move_widen_failed),
        ("moves_internal_refused", moves_internal_refused),
        ("moves_peak_active", moves_peak_active),
        ("nis_n", nis_n),
        ("pool_refused", pool_refused),
        ("flood_held", flood_held),
        ("flood_bypassed", flood_bypassed),
    ];
    let mut out: Vec<(String, String)> = Vec::with_capacity(scalars.len() + 12);
    for (name, value) in scalars {
        out.push((name.to_owned(), value.to_string()));
    }
    for (name, value) in REFUSE_NAMES.iter().zip(refused) {
        out.push((format!("refused_{name}"), value.to_string()));
    }
    for (name, value) in END_NAMES.iter().zip(ended) {
        out.push((format!("ended_{name}"), value.to_string()));
    }
    out.push(("nis_sum".to_owned(), nis_sum.to_string()));
    out
}

/// What each counter gained from `prev` to `now`. A counter that went down (a restored
/// checkpoint) reads as no gain; the sum of the normalised innovations is the exception, a float
/// difference. The peak counter's change is how far the peak rose.
pub fn tracker_stats_delta(now: &TrackerStats, prev: &TrackerStats) -> TrackerStats {
    TrackerStats {
        refused: array_delta(&now.refused, &prev.refused),
        ended: array_delta(&now.ended, &prev.ended),
        nis_sum: now.nis_sum - prev.nis_sum,
        offered: now.offered.saturating_sub(prev.offered),
        ident_conflicts: now.ident_conflicts.saturating_sub(prev.ident_conflicts),
        applied: now.applied.saturating_sub(prev.applied),
        duplicates: now.duplicates.saturating_sub(prev.duplicates),
        late_window: now.late_window.saturating_sub(prev.late_window),
        late_ring: now.late_ring.saturating_sub(prev.late_ring),
        refiltered: now.refiltered.saturating_sub(prev.refiltered),
        replayed: now.replayed.saturating_sub(prev.replayed),
        jump_rejected: now.jump_rejected.saturating_sub(prev.jump_rejected),
        numerical_refused: now.numerical_refused.saturating_sub(prev.numerical_refused),
        resyncs: now.resyncs.saturating_sub(prev.resyncs),
        alt_rejected: now.alt_rejected.saturating_sub(prev.alt_rejected),
        alt_geometric_skipped: now
            .alt_geometric_skipped
            .saturating_sub(prev.alt_geometric_skipped),
        capacity_refused: now.capacity_refused.saturating_sub(prev.capacity_refused),
        started: now.started.saturating_sub(prev.started),
        confirmed: now.confirmed.saturating_sub(prev.confirmed),
        init_implausible: now.init_implausible.saturating_sub(prev.init_implausible),
        init_window_expired: now
            .init_window_expired
            .saturating_sub(prev.init_window_expired),
        init_window_extended: now
            .init_window_extended
            .saturating_sub(prev.init_window_extended),
        speed_implausible: now.speed_implausible.saturating_sub(prev.speed_implausible),
        moves_alt_restarted: now
            .moves_alt_restarted
            .saturating_sub(prev.moves_alt_restarted),
        ticks: now.ticks.saturating_sub(prev.ticks),
        ticks_skipped: now.ticks_skipped.saturating_sub(prev.ticks_skipped),
        rows_computed: now.rows_computed.saturating_sub(prev.rows_computed),
        rows_unrepresentable: now
            .rows_unrepresentable
            .saturating_sub(prev.rows_unrepresentable),
        rows_uncertain: now.rows_uncertain.saturating_sub(prev.rows_uncertain),
        nan_covariance: now.nan_covariance.saturating_sub(prev.nan_covariance),
        velocity_gated: now.velocity_gated.saturating_sub(prev.velocity_gated),
        time_held: now.time_held.saturating_sub(prev.time_held),
        time_steps: now.time_steps.saturating_sub(prev.time_steps),
        time_held_applied: now.time_held_applied.saturating_sub(prev.time_held_applied),
        time_steps_back: now.time_steps_back.saturating_sub(prev.time_steps_back),
        time_future_dropped: now
            .time_future_dropped
            .saturating_sub(prev.time_future_dropped),
        time_sensor_evicted: now
            .time_sensor_evicted
            .saturating_sub(prev.time_sensor_evicted),
        moves_unconfirmed: now.moves_unconfirmed.saturating_sub(prev.moves_unconfirmed),
        moves_confirmed: now.moves_confirmed.saturating_sub(prev.moves_confirmed),
        moves_rolled_back: now.moves_rolled_back.saturating_sub(prev.moves_rolled_back),
        moves_undecided: now.moves_undecided.saturating_sub(prev.moves_undecided),
        moves_decision_rejected: now
            .moves_decision_rejected
            .saturating_sub(prev.moves_decision_rejected),
        moves_late: now.moves_late.saturating_sub(prev.moves_late),
        moves_rollback_lost_late: now
            .moves_rollback_lost_late
            .saturating_sub(prev.moves_rollback_lost_late),
        moves_abandoned_ended: now
            .moves_abandoned_ended
            .saturating_sub(prev.moves_abandoned_ended),
        moves_abandoned_restarted: now
            .moves_abandoned_restarted
            .saturating_sub(prev.moves_abandoned_restarted),
        moves_abandoned_resync: now
            .moves_abandoned_resync
            .saturating_sub(prev.moves_abandoned_resync),
        moves_abandoned_demoted: now
            .moves_abandoned_demoted
            .saturating_sub(prev.moves_abandoned_demoted),
        moves_old_path_votes: now
            .moves_old_path_votes
            .saturating_sub(prev.moves_old_path_votes),
        moves_old_path_unpredictable: now
            .moves_old_path_unpredictable
            .saturating_sub(prev.moves_old_path_unpredictable),
        moves_resync_marked: now
            .moves_resync_marked
            .saturating_sub(prev.moves_resync_marked),
        move_no_snapshot: now.move_no_snapshot.saturating_sub(prev.move_no_snapshot),
        move_widen_failed: now.move_widen_failed.saturating_sub(prev.move_widen_failed),
        moves_internal_refused: now
            .moves_internal_refused
            .saturating_sub(prev.moves_internal_refused),
        moves_peak_active: now.moves_peak_active.saturating_sub(prev.moves_peak_active),
        nis_n: now.nis_n.saturating_sub(prev.nis_n),
        pool_refused: now.pool_refused.saturating_sub(prev.pool_refused),
        flood_held: now.flood_held.saturating_sub(prev.flood_held),
        flood_bypassed: now.flood_bypassed.saturating_sub(prev.flood_bypassed),
    }
}

fn array_delta<const N: usize>(now: &[u64; N], prev: &[u64; N]) -> [u64; N] {
    let mut out = [0u64; N];
    for ((slot, now), prev) in out.iter_mut().zip(now).zip(prev) {
        *slot = now.saturating_sub(*prev);
    }
    out
}

/// The columns of the frame index and the compact report that carry the tracker's counts: every
/// counter cumulative under its name, then the change in this frame under `<name>_delta`.
pub fn tracker_count_columns(now: &TrackerStats, delta: &TrackerStats) -> Vec<(String, String)> {
    let mut columns = tracker_counters(now);
    for (name, value) in tracker_counters(delta) {
        columns.push((format!("{name}_delta"), value));
    }
    columns
}

/// What a frame's not-shown count is made of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotShownBasis {
    /// Distinct aircraft: every counted event was tied to its aircraft.
    #[default]
    Distinct,
    /// Counted events (plus the live tracks without a row): an event the tracker counts without
    /// naming its aircraft (a row refused while the clock advanced, or more distinct aircraft than
    /// [`MAX_LOSS_ADDRESSES`]) leaves the distinct count underivable, so the events are counted.
    Events,
}

impl NotShownBasis {
    pub fn text(self) -> &'static str {
        match self {
            NotShownBasis::Distinct => "DISTINCT",
            NotShownBasis::Events => "EVENTS",
        }
    }
}

/// A track that was in an open alert and was dropped, held for the status strip.
// A7.2: cold struct, size guard waived (at most MAX_LOST_ALERT_TRACKS per frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LostAlertTrack {
    pub address: u32,
    /// Its callsign when the tracker had one, else the address in hexadecimal.
    pub label: String,
    /// The frame time at which the drop was noticed.
    pub lost_ns: i64,
}

/// Appends a lost alerting track (a session's state).
pub(crate) fn lost_encode(track: &LostAlertTrack, enc: &mut Enc) {
    let LostAlertTrack {
        address,
        label,
        lost_ns,
    } = track;
    enc.u32(*address);
    text_encode(enc, label);
    enc.i64(*lost_ns);
}

/// Reads what [`lost_encode`] wrote.
pub(crate) fn lost_decode(dec: &mut Dec<'_>) -> Result<LostAlertTrack, CodecError> {
    Ok(LostAlertTrack {
        address: dec.u32()?,
        label: text_decode(dec, MAX_STRIP_TEXT, "loss.label")?,
        lost_ns: dec.i64()?,
    })
}

/// The account of one frame's missing or lost tracks, published with the frame.
// A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackLossFrame {
    /// Aircraft that may be missing from the scope and the nets this frame (0: none). The tracker
    /// refused a measurement (full table, failed numerical prediction), refused a row (covariance
    /// not a number), let a tentative track expire unconfirmed, or a live confirmed track had no
    /// row at the frame time (`live_without_row`).
    pub tracks_not_shown: u32,
    pub basis: NotShownBasis,
    /// Live confirmed tracks that had no row stamped at the frame time.
    pub live_without_row: u32,
    /// Tracks dropped this frame after the coast limit (`END_DROPPED`): expected, not a fault.
    pub tracks_dropped: u32,
    /// Of those, tracks that were in an open conflict or terrain alert in the frame before.
    pub alerting_track_dropped: u32,
    /// The lost alerting tracks still on the strip this frame (age at most 10 s), newest first.
    pub alert_track_lost: Vec<LostAlertTrack>,
}

/// The tracker events that put an aircraft in doubt on the scope or in the nets, as a count: the
/// four counters whose events name no row that was shown. Rows flagged uncertain are not among
/// them: the tracker publishes those.
pub fn not_shown_events(stats: &TrackerStats) -> u64 {
    stats
        .capacity_refused
        .saturating_add(stats.numerical_refused)
        .saturating_add(stats.nan_covariance)
        .saturating_add(stats.init_window_expired)
        .saturating_add(stats.pool_refused)
        .saturating_add(stats.flood_held)
}

/// The per-session memory behind [`TrackLossFrame`].
// A7.2: cold struct, size guard waived (one per session).
#[derive(Clone, Debug, Default)]
pub(crate) struct TrackLossState {
    /// The tracker's counters at the end of the previous frame.
    pub stats_prev: TrackerStats,
    /// Aircraft named by counted events since the previous frame.
    addresses: BTreeSet<u32>,
    /// Counted events tied to an aircraft in `addresses`.
    attributed: u64,
    /// Entries of the tracker's log of ended tracks already read, and its overflow count then.
    log_cursor: usize,
    log_overflow_seen: u64,
    /// Aircraft in an open alert at the end of the previous frame, sorted.
    alerting_prev: Vec<u32>,
    /// Lost alerting tracks not yet aged out.
    lost: Vec<LostAlertTrack>,
    /// Tracks pushed out of `lost` by a newer one while it was full, since start.
    replaced: u64,
    /// Rows made in a frame for a track that had ended, taken another key or begun again by the
    /// frame's end, so that they are not in it (OA-REG-135), since start.
    pub ended_rows: u64,
}

impl TrackLossState {
    /// Appends the account (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let TrackLossState {
            stats_prev,
            addresses,
            attributed,
            log_cursor,
            log_overflow_seen,
            alerting_prev,
            lost,
            replaced,
            ended_rows,
        } = self;
        tracker_stats_encode(stats_prev, enc);
        enc.usize(addresses.len());
        for address in addresses {
            enc.u32(*address);
        }
        enc.u64(*attributed);
        enc.usize(*log_cursor);
        enc.u64(*log_overflow_seen);
        column_encode(enc, alerting_prev, Enc::u32);
        enc.usize(lost.len());
        for track in lost {
            lost_encode(track, enc);
        }
        enc.u64(*replaced);
        enc.u64(*ended_rows);
    }

    /// Reads what [`TrackLossState::encode`] wrote, for a session of at most `max_tracks`.
    pub(crate) fn decode(
        &mut self,
        max_tracks: usize,
        dec: &mut Dec<'_>,
    ) -> Result<(), CodecError> {
        self.stats_prev = tracker_stats_decode(dec)?;
        self.addresses.clear();
        for _ in 0..dec.len(MAX_LOSS_ADDRESSES, "loss.addresses")? {
            refuse_unless(self.addresses.insert(dec.u32()?), "loss.addresses")?;
        }
        self.attributed = dec.u64()?;
        self.log_cursor = dec.usize()?;
        self.log_overflow_seen = dec.u64()?;
        let alerting = 0..=max_tracks;
        column_decode(
            dec,
            &mut self.alerting_prev,
            alerting,
            "loss.alerting",
            |d| d.u32(),
        )?;
        self.lost.clear();
        for _ in 0..dec.len(MAX_LOST_ALERT_TRACKS, "loss.lost")? {
            self.lost.push(lost_decode(dec)?);
        }
        self.replaced = dec.u64()?;
        self.ended_rows = dec.u64()?;
        Ok(())
    }

    /// Notes the events one measurement caused, against its aircraft.
    pub fn note_measurement(&mut self, before: &TrackerStats, after: &TrackerStats, address: u32) {
        let events = not_shown_events(after).saturating_sub(not_shown_events(before));
        if events == 0 {
            return;
        }
        if self.addresses.len() < MAX_LOSS_ADDRESSES || self.addresses.contains(&address) {
            self.addresses.insert(address);
            self.attributed = self.attributed.saturating_add(events);
        }
    }

    /// Notes one report the radar fusion refused, against its aircraft: it counts as one
    /// not-shown event, as a report the tracker refuses does.
    pub fn note_refused(&mut self, address: u32) {
        if self.addresses.len() < MAX_LOSS_ADDRESSES || self.addresses.contains(&address) {
            self.addresses.insert(address);
            self.attributed = self.attributed.saturating_add(1);
        }
    }

    /// The aircraft `old` is now `new` (OA-REG-100): its alert and its not-shown events go on
    /// under the new key. A track that ended into the address track of its own aircraft is not a
    /// drop of an alerting track: the key's alert is the address track's from here on, so the
    /// tracker's log entry for the old key finds no alerting aircraft named by it.
    pub fn rename_key(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        if self.addresses.remove(&old) {
            self.addresses.insert(new);
        }
        let mut held = false;
        for address in self.alerting_prev.iter_mut().filter(|a| **a == old) {
            *address = new;
            held = true;
        }
        if held {
            self.alerting_prev.sort_unstable();
            self.alerting_prev.dedup();
        }
        for lost in self.lost.iter_mut().filter(|l| l.address == old) {
            lost.address = new;
        }
    }

    /// The not-shown count of the frame ending now: `stats` are the tracker's counters,
    /// `without_row` the live confirmed tracks that had no row at the frame time.
    pub fn not_shown(&self, stats: &TrackerStats, without_row: &[u32]) -> (u32, NotShownBasis) {
        let events = not_shown_events(stats).saturating_sub(not_shown_events(&self.stats_prev));
        let lwr = u64::try_from(without_row.len()).unwrap_or(u64::MAX);
        if events <= self.attributed {
            let mut distinct = self.addresses.clone();
            distinct.extend(without_row.iter().copied());
            let n = u32::try_from(distinct.len()).unwrap_or(u32::MAX);
            (n, NotShownBasis::Distinct)
        } else {
            let n = events.saturating_add(lwr);
            (u32::try_from(n).unwrap_or(u32::MAX), NotShownBasis::Events)
        }
    }

    /// Reads the tracker's log of ended tracks for the drops since the last frame and decides
    /// which were of tracks in an alert. `live_now` are the live confirmed addresses, ascending, `label_of`
    /// names an aircraft. Returns `(tracks_dropped, alerting_track_dropped)`.
    pub fn drops(
        &mut self,
        stats: &TrackerStats,
        log: &oa_track::TrackLog,
        live_now: &[u32],
        time_ns: i64,
        label_of: &dyn Fn(u32) -> String,
    ) -> (u32, u32) {
        let dropped_of = |stats: &TrackerStats| {
            stats
                .ended
                .get(usize::from(END_DROPPED))
                .copied()
                .unwrap_or(0)
        };
        let dropped_total = dropped_of(stats).saturating_sub(dropped_of(&self.stats_prev));
        let mut logged: BTreeSet<u32> = BTreeSet::new();
        let mut logged_drops = 0u64;
        let from = self.log_cursor.min(log.addr.len());
        for (address, reason) in log.addr.iter().zip(log.reason.iter()).skip(from) {
            if *reason == END_DROPPED {
                logged.insert(*address);
                logged_drops += 1;
            }
        }
        // Entries the log had no room for: those drops are known by count only.
        let log_lost = log.overflow > self.log_overflow_seen;
        let unlogged = dropped_total.saturating_sub(logged_drops) > 0 && log_lost;
        let mut alerting = 0u32;
        for address in &self.alerting_prev {
            let dropped =
                logged.contains(address) || (unlogged && live_now.binary_search(address).is_err());
            if dropped {
                alerting = alerting.saturating_add(1);
                self.lost.retain(|held| held.address != *address);
                if self.lost.len() >= MAX_LOST_ALERT_TRACKS {
                    self.lost.remove(0);
                    self.replaced = self.replaced.saturating_add(1);
                }
                self.lost.push(LostAlertTrack {
                    address: *address,
                    label: label_of(*address),
                    lost_ns: time_ns,
                });
            }
        }
        self.log_cursor = log.addr.len();
        self.log_overflow_seen = log.overflow;
        (u32::try_from(dropped_total).unwrap_or(u32::MAX), alerting)
    }

    /// `(held, capacity, replaced since start)` of the lost-track list, for the fill monitor.
    pub fn fill(&self) -> (usize, usize, u64) {
        (self.lost.len(), MAX_LOST_ALERT_TRACKS, self.replaced)
    }

    /// The tracker's log was emptied after the last reading: the next entry is the first unread.
    pub fn log_drained(&mut self) {
        self.log_cursor = 0;
    }

    /// The lost alerting tracks still shown at `time_ns` (age at most [`ALERT_TRACK_LOST_SHOWN_NS`]),
    /// newest first; older ones are forgotten.
    pub fn shown_lost(&mut self, time_ns: i64) -> Vec<LostAlertTrack> {
        self.lost.retain(|held| {
            time_ns
                .checked_sub(held.lost_ns)
                .is_some_and(|age| (0..=ALERT_TRACK_LOST_SHOWN_NS).contains(&age))
        });
        self.lost.iter().rev().cloned().collect()
    }

    /// Closes the frame: the next frame's changes are counted from `stats`, and `alerting` are the
    /// aircraft in an open alert now.
    pub fn finish_frame(&mut self, stats: &TrackerStats, mut alerting: Vec<u32>) {
        self.stats_prev = *stats;
        self.addresses.clear();
        self.attributed = 0;
        alerting.sort_unstable();
        alerting.dedup();
        self.alerting_prev = alerting;
    }
}

/// The strip text `TRACKS NOT SHOWN <n>`.
pub fn tracks_not_shown_text(n: u32) -> String {
    format!("TRACKS NOT SHOWN {n}")
}

/// The strip text with the reason of a flood: `TRACKS NOT SHOWN <n> TABLE FULL <a> FLOOD HELD <b>`
/// when the tracker held or refused addresses to keep its table (`b` over 0), else
/// [`tracks_not_shown_text`]. `a` and `b` are the frame's events: addresses refused for a full
/// table, and addresses refused for a full pool of their source plus tracks held for want of a
/// token (OA-TRK-450).
pub fn tracks_not_shown_breakdown_text(n: u32, table_full: u32, flood_held: u32) -> String {
    if flood_held == 0 {
        return tracks_not_shown_text(n);
    }
    format!("TRACKS NOT SHOWN {n} TABLE FULL {table_full} FLOOD HELD {flood_held}")
}

/// The strip text `ALERT TRACK LOST <label>`, with `+<k>` for k further lost tracks.
pub fn alert_track_lost_text(lost: &[LostAlertTrack]) -> Option<String> {
    let first = lost.first()?;
    let more = lost.len() - 1;
    Some(if more == 0 {
        format!("ALERT TRACK LOST {}", first.label)
    } else {
        format!("ALERT TRACK LOST {} +{more}", first.label)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use oa_track::TrackLog;

    /// Every field of the tracker's counters holds a different value (1 for the first, 2 for the
    /// next, and so on, in the struct's order). Naming each field with no `..` makes a counter
    /// added to the struct stop this test compiling until it is given a value here and published.
    fn numbered() -> TrackerStats {
        TrackerStats {
            offered: 1,
            ident_conflicts: 2,
            applied: 3,
            refused: [4, 5, 6, 7, 8, 9, 10],
            duplicates: 11,
            late_window: 12,
            late_ring: 13,
            refiltered: 14,
            replayed: 15,
            jump_rejected: 16,
            numerical_refused: 17,
            resyncs: 18,
            alt_rejected: 19,
            alt_geometric_skipped: 20,
            capacity_refused: 21,
            started: 22,
            confirmed: 23,
            ended: [24, 25, 26],
            init_implausible: 27,
            init_window_expired: 28,
            init_window_extended: 29,
            speed_implausible: 30,
            moves_alt_restarted: 31,
            ticks: 32,
            ticks_skipped: 33,
            rows_computed: 34,
            rows_unrepresentable: 35,
            rows_uncertain: 36,
            nan_covariance: 37,
            velocity_gated: 38,
            time_held: 39,
            time_steps: 40,
            time_held_applied: 41,
            time_steps_back: 42,
            time_future_dropped: 43,
            time_sensor_evicted: 44,
            moves_unconfirmed: 45,
            moves_confirmed: 46,
            moves_rolled_back: 47,
            moves_undecided: 48,
            moves_decision_rejected: 49,
            moves_late: 50,
            moves_rollback_lost_late: 51,
            moves_abandoned_ended: 52,
            moves_abandoned_restarted: 53,
            moves_abandoned_resync: 54,
            moves_abandoned_demoted: 55,
            moves_old_path_votes: 56,
            moves_old_path_unpredictable: 57,
            moves_resync_marked: 58,
            move_no_snapshot: 59,
            move_widen_failed: 60,
            moves_internal_refused: 61,
            moves_peak_active: 62,
            nis_sum: 63.5,
            nis_n: 64,
            pool_refused: 65,
            flood_held: 66,
            flood_bypassed: 67,
        }
    }

    // Derivation: `numbered` gives the 67 values 1 to 67 (the 3 array fields give 10 of them, and
    // the float 63.5). Every value must be a published column: 67 cumulative columns, whose values
    // are those numbers, then the same 67 as `<name>_delta`; the delta of a stats value against
    // itself reads 0 for each counter, and against the all-zero default reads the values.
    // REQ: OA-REG-036
    #[test]
    fn every_tracker_counter_is_published_cumulative_and_as_a_delta() {
        let stats = numbered();
        let columns = tracker_count_columns(&stats, &stats);
        assert_eq!(columns.len(), 2 * 67);
        let published: Vec<&str> = columns.iter().take(67).map(|(_, v)| v.as_str()).collect();
        for expected in (1..=67).map(|v| {
            if v == 63 {
                "63.5".to_owned()
            } else {
                v.to_string()
            }
        }) {
            assert!(
                published.contains(&expected.as_str()),
                "no column carries {expected}"
            );
        }
        let names: BTreeSet<&str> = columns.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.len(), columns.len(), "column names are distinct");
        assert!(names.contains("alt_rejected") && names.contains("alt_rejected_delta"));
        assert!(names.contains("refused_mode_a_out_of_range"));
        assert!(names.contains("ended_dropped_no_update_delta"));
        let none = tracker_stats_delta(&stats, &stats);
        for (name, value) in tracker_counters(&none) {
            assert!(value == "0", "{name} reads {value}");
        }
        let all = tracker_stats_delta(&stats, &TrackerStats::default());
        assert_eq!(all, stats);
        // A counter that went down (a restored checkpoint) reads as no gain, never a wrap.
        assert_eq!(
            tracker_stats_delta(&TrackerStats::default(), &stats).applied,
            0
        );
    }

    fn stats_with(capacity: u64, nan: u64) -> TrackerStats {
        TrackerStats {
            capacity_refused: capacity,
            nan_covariance: nan,
            ..TrackerStats::default()
        }
    }

    // Derivation: two events were tied to aircraft 7 and 9 (1 each) and the tracker counted
    // exactly 2 events, so the count is the distinct aircraft: 2, plus the live track 9 with no row
    // (already named) and 11 (new) gives 3. A third counted event no measurement named (a row
    // refused while the clock advanced) leaves distinct underivable: the basis is events, 3 + the 1
    // track without a row, which is 4.
    // REQ: OA-REG-037
    #[test]
    fn the_count_is_distinct_aircraft_until_an_event_names_none_and_then_events() {
        let mut state = TrackLossState::default();
        state.note_measurement(&stats_with(0, 0), &stats_with(1, 0), 7);
        state.note_measurement(&stats_with(1, 0), &stats_with(1, 1), 9);
        assert_eq!(
            state.not_shown(&stats_with(1, 1), &[9, 11]),
            (3, NotShownBasis::Distinct)
        );
        assert_eq!(
            state.not_shown(&stats_with(1, 2), &[11]),
            (4, NotShownBasis::Events)
        );
        // Rows flagged uncertain are published by the tracker, so they are not counted.
        let uncertain = TrackerStats {
            rows_uncertain: 50,
            ..TrackerStats::default()
        };
        assert_eq!(not_shown_events(&uncertain), 0);
    }

    // Derivation: more distinct aircraft than MAX_LOSS_ADDRESSES (4096) cannot all be held; the
    // 4097th event is counted but not named, so the frame falls back to events: 4097.
    // REQ: OA-REG-037
    #[test]
    fn past_the_address_bound_the_count_is_events() {
        let mut state = TrackLossState::default();
        let mut now = TrackerStats::default();
        for k in 0..=MAX_LOSS_ADDRESSES as u64 {
            let before = now;
            now.capacity_refused += 1;
            state.note_measurement(&before, &now, u32::try_from(k).unwrap());
        }
        assert_eq!(state.not_shown(&now, &[]), (4097, NotShownBasis::Events));
    }

    fn log_of(entries: &[(u32, u8)], overflow: u64) -> TrackLog {
        let mut log = oa_track::log_new(8);
        for &(address, reason) in entries {
            log.addr.push(address);
            log.first_ns.push(0);
            log.confirmed_ns.push(0);
            log.last_ns.push(0);
            log.updates.push(1);
            log.reason.push(reason);
        }
        log.overflow = overflow;
        log
    }

    fn ended(dropped: u64, flushed: u64) -> TrackerStats {
        let mut stats = TrackerStats::default();
        stats.ended[usize::from(END_DROPPED)] = dropped;
        stats.ended[usize::from(oa_track::END_FLUSHED)] = flushed;
        stats
    }

    // Derivation: aircraft 5 and 6 were in alerts; the log shows 5 and 7 dropped (reason 0) and 6
    // flushed (reason 2). The tracker counted 2 drops; only 5 was in an alert, so 1 alerting
    // track dropped (6 was flushed, 7 was in no alert). With the log full (overflow 1) and a drop counted that it does not
    // hold, an alerting aircraft that is no longer live is taken as dropped (it is not known
    // not to be): aircraft 6 here. One still live (5) is not.
    // REQ: OA-REG-039
    #[test]
    fn a_drop_in_the_log_is_alerting_only_for_an_aircraft_that_was_in_an_alert() {
        let label = |address: u32| format!("A{address}");
        let mut state = TrackLossState::default();
        state.finish_frame(&TrackerStats::default(), vec![6, 5, 5]);
        let log = log_of(
            &[
                (5, END_DROPPED),
                (6, oa_track::END_FLUSHED),
                (7, END_DROPPED),
            ],
            0,
        );
        let live: [u32; 0] = [];
        assert_eq!(
            state.drops(&ended(2, 1), &log, &live, 70 * SECOND_NS, &label),
            (2, 1)
        );
        assert_eq!(state.shown_lost(70 * SECOND_NS)[0].label, "A5");

        let mut state = TrackLossState::default();
        state.finish_frame(&TrackerStats::default(), vec![5, 6]);
        let full = log_of(&[], 1);
        let live = [5u32];
        assert_eq!(
            state.drops(&ended(1, 0), &full, &live, 70 * SECOND_NS, &label),
            (1, 1)
        );
        assert_eq!(state.shown_lost(70 * SECOND_NS)[0].address, 6);
    }

    // Derivation: the session empties the tracker's log after each reading, so the next frame's
    // log starts at entry 0. Frame one reads two drops (5 and 6, both in an alert) and the log is
    // emptied (`log_drained`); frame two's log holds one drop, of aircraft 7 in an alert, at entry
    // 0, and it is read: alerting 1. Without `log_drained` the cursor stays at 2 and the entry is
    // skipped (alerting 0, the aircraft not shown as lost).
    // REQ: OA-REG-039
    #[test]
    fn a_log_emptied_after_its_reading_is_read_again_from_its_first_entry() {
        let label = |address: u32| format!("A{address}");
        let mut state = TrackLossState::default();
        state.finish_frame(&TrackerStats::default(), vec![5, 6]);
        let live: [u32; 0] = [];
        let first = log_of(&[(5, END_DROPPED), (6, END_DROPPED)], 0);
        assert_eq!(
            state.drops(&ended(2, 0), &first, &live, 70 * SECOND_NS, &label),
            (2, 2)
        );
        state.log_drained();
        state.finish_frame(&ended(2, 0), vec![7]);
        let second = log_of(&[(7, END_DROPPED)], 0);
        assert_eq!(
            state.drops(&ended(3, 0), &second, &live, 71 * SECOND_NS, &label),
            (1, 1)
        );
        assert!(state
            .shown_lost(71 * SECOND_NS)
            .iter()
            .any(|l| l.address == 7));
    }

    // Derivation: aircraft 5 is in an alert, then ends into the address track 9 of the same
    // aircraft (the tracker logs the end of 5 as dropped). After the key change the alert is 9's,
    // so the log's entry for 5 names no aircraft in an alert: tracks dropped 1, alerting 0, and
    // nothing lost to show. Without the change the same log reads alerting 1.
    // REQ: OA-REG-100
    #[test]
    fn a_track_that_ended_into_its_address_track_is_not_an_alerting_track_dropped() {
        let label = |address: u32| format!("A{address}");
        let log = log_of(&[(5, END_DROPPED)], 0);
        let live = [9u32];
        let mut plain = TrackLossState::default();
        plain.finish_frame(&TrackerStats::default(), vec![5, 7]);
        assert_eq!(
            plain.drops(&ended(1, 0), &log, &live, 70 * SECOND_NS, &label),
            (1, 1)
        );
        let mut renamed = TrackLossState::default();
        renamed.finish_frame(&TrackerStats::default(), vec![5, 7]);
        renamed.rename_key(5, 9);
        assert_eq!(
            renamed.drops(&ended(1, 0), &log, &live, 70 * SECOND_NS, &label),
            (1, 0)
        );
        assert!(renamed.shown_lost(70 * SECOND_NS).is_empty());
        // The alerting list is the new key's and the other aircraft's, in order, once each.
        renamed.finish_frame(&ended(1, 0), vec![9, 7, 9]);
        assert_eq!(renamed.alerting_prev, [7, 9]);
    }

    // Derivation: the key change gives the old key's alerting entry, not-shown aircraft and lost
    // track to the new key; both keys alerting leave one entry; an equal key changes nothing.
    // REQ: OA-REG-100
    #[test]
    fn a_key_change_moves_the_loss_account_to_the_new_key() {
        let mut state = TrackLossState::default();
        state.finish_frame(&TrackerStats::default(), vec![3, 5, 9]);
        state.addresses.insert(5);
        state.addresses.insert(4);
        state.lost = vec![
            LostAlertTrack {
                address: 5,
                label: "X".to_owned(),
                lost_ns: 1,
            },
            LostAlertTrack {
                address: 4,
                label: "Y".to_owned(),
                lost_ns: 2,
            },
        ];
        state.rename_key(5, 5);
        assert_eq!(state.alerting_prev, [3, 5, 9]);
        state.rename_key(5, 9);
        assert_eq!(state.alerting_prev, [3, 9]);
        assert_eq!(state.addresses.iter().copied().collect::<Vec<_>>(), [4, 9]);
        let lost: Vec<u32> = state.lost.iter().map(|l| l.address).collect();
        assert_eq!(lost, [9, 4]);
        // An aircraft that was not named stays as it was.
        state.rename_key(77, 78);
        assert_eq!(state.alerting_prev, [3, 9]);
        assert_eq!(state.addresses.iter().copied().collect::<Vec<_>>(), [4, 9]);
    }

    // Derivation: nine aircraft in an alert are dropped in one frame; the list holds 8, so the
    // ninth pushes the first out: the list reads 8 of 8 and one replacement.
    // REQ: OA-REG-083
    #[test]
    fn a_lost_track_pushed_out_of_the_full_list_is_counted_as_replaced() {
        let label = |address: u32| format!("A{address}");
        let mut state = TrackLossState::default();
        let addresses: Vec<u32> = (1..=9).collect();
        state.finish_frame(&TrackerStats::default(), addresses.clone());
        let live: [u32; 0] = [];
        let drops: Vec<(u32, u8)> = addresses.iter().map(|a| (*a, END_DROPPED)).collect();
        let log = log_of(&drops, 0);
        state.drops(&ended(9, 0), &log, &live, 70 * SECOND_NS, &label);
        assert_eq!(state.fill(), (MAX_LOST_ALERT_TRACKS, 8, 1));
        assert!(state.lost.iter().all(|held| held.address != 1));
    }

    // Derivation: a track lost at 70 s is shown while 70 s + age; age 0, 10 s (the limit) and
    // 10 s + 1 ns: the first two shown, the last forgotten. A frame dated before the loss (age -1
    // ns) is not shown either. The text is "ALERT TRACK LOST <label>" and "+k" for k more.
    // REQ: OA-REG-039
    #[test]
    fn a_lost_alert_track_is_shown_to_exactly_ten_seconds_of_age() {
        let lost = LostAlertTrack {
            address: 1,
            label: "UAL1".to_owned(),
            lost_ns: 70 * SECOND_NS,
        };
        let held = |state: &mut TrackLossState| {
            state.lost = vec![lost.clone()];
        };
        for (age_ns, shown) in [
            (0, true),
            (ALERT_TRACK_LOST_SHOWN_NS, true),
            (ALERT_TRACK_LOST_SHOWN_NS + 1, false),
            (-1, false),
        ] {
            let mut state = TrackLossState::default();
            held(&mut state);
            let now = lost.lost_ns + age_ns;
            assert_eq!(
                state.shown_lost(now).len(),
                usize::from(shown),
                "age {age_ns}"
            );
        }
        assert_eq!(ALERT_TRACK_LOST_SHOWN_NS, 10_000_000_000);
        assert_eq!(
            alert_track_lost_text(std::slice::from_ref(&lost)).as_deref(),
            Some("ALERT TRACK LOST UAL1")
        );
        let two = [lost.clone(), lost];
        assert_eq!(
            alert_track_lost_text(&two).as_deref(),
            Some("ALERT TRACK LOST UAL1 +1")
        );
        assert_eq!(alert_track_lost_text(&[]), None);
        assert_eq!(tracks_not_shown_text(3), "TRACKS NOT SHOWN 3");
    }
}
