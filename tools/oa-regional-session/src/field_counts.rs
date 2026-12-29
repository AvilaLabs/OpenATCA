//! The counts watched in service, name to value (OA-REG-163): what shows a hazard happening or its
//! guard failing in a running session. `docs/safety/field-monitoring.toml` names, for each hazard,
//! the ones that are its own. The console writes them to the journal.

use crate::runtime::{regional_neighbours, regional_rejected_rows, RegionalFrame, RegionalRuntime};
use oa_safety::net::{NetReport, Reason};

macro_rules! counts {
    ($($id:ident => $name:literal,)*) => {
        #[derive(Clone, Copy, Debug)]
        pub enum Count { $($id),* }
        /// The names of the counts, in the order of [`Count`].
        pub const NAMES: &[&str] = &[$($name),*];
    };
}

counts! {
    CaNotEvaluated => "ca.not_evaluated",
    CaCandidatesDropped => "ca.candidates_dropped",
    CaUntrackedPairs => "ca.untracked_pairs",
    CaWorkShort => "ca.work_short",
    CaInputShort => "ca.input_short",
    MsawAltMissing => "msaw.alt_missing",
    MsawProtectionLost => "msaw.protection_lost",
    MsawNoCoverage => "msaw.no_coverage",
    MsawFloorMismatch => "msaw.floor_mismatch",
    MsawQnhMissing => "msaw.qnh_missing",
    MsawOpenTableRefused => "msaw.open_table_refused",
    MsawChartAbsent => "msaw.chart_absent",
    AltimeterDoubt => "weather.altimeter_doubt_cycles",
    TrackerRefused => "tracker.refused",
    TrackerCapacityRefused => "tracker.capacity_refused",
    TrackerNumericalRefused => "tracker.numerical_refused",
    TrackerRowsUnrepresentable => "tracker.rows_unrepresentable",
    TrackerRowsUncertain => "tracker.rows_uncertain",
    TrackerNanCovariance => "tracker.nan_covariance",
    TrackerLateWindow => "tracker.late_window",
    TrackerDuplicates => "tracker.duplicates",
    TrackerTicksSkipped => "tracker.ticks_skipped",
    TrackerTimeFutureDropped => "tracker.time_future_dropped",
    TrackerJumpRejected => "tracker.jump_rejected",
    TrackerResyncs => "tracker.resyncs",
    TrackerPoolRefused => "tracker.pool_refused",
    TrackerFloodHeld => "tracker.flood_held",
    TrackerIdentConflicts => "tracker.ident_conflicts",
    MeasurementRejections => "input.measurement_rejections",
    AltitudeOutOfRange => "input.altitude_out_of_range",
    RowsSetAside => "input.rows_set_aside",
    FlightRefused => "flight.refused",
    FlightConflicts => "flight.conflicts",
    FlightHandoffBreaks => "flight.feed_handoff_breaks",
    FlightAdapterRefusals => "flight.adapter_refusals",
    FlightSourceMismatch => "flight.source_mismatch_refusals",
    FlightInvalidTimestamps => "flight.invalid_timestamps",
    NamAbiRefused => "nam.abi_refused_after_transfer",
    NamNoticesOverwritten => "nam.notices_overwritten",
    BannerHidden => "display.banner_hidden",
    TargetsUnderBanner => "display.targets_under_banner",
    TextClipped => "display.text_clipped",
    TrafficRefused => "display.traffic_refused",
    TextStated => "display.text_stated",
    TextBelowFloor => "display.text_below_floor_frames",
    ReportsRefused => "display.reports_refused",
    ReportsLate => "display.reports_late",
    RequiredNotPresented => "display.required_not_presented",
    AuralNotShown => "display.aural_not_shown_frames",
    AuralWithoutAlert => "display.aural_without_alert_frames",
    PeerStateDiffers => "link.peer_state_differs",
    ExchangesFailed => "link.exchanges_failed",
    WakeNotChecked => "wake.pairs_not_checked",
    RefusedAtLimit => "console.refused_at_limit",
    RowsDropped => "console.rows_dropped",
    EntriesRefused => "console.entries_refused",
    RequestsNotRead => "console.requests_not_read",
    MarkersOmitted => "console.markers_omitted",
    InputsNotLogged => "recording.inputs_not_logged",
    LogStopped => "recording.log_stopped",
    RefusalRecordsLost => "recording.refusal_records_lost",
    QuarantineQueueFull => "quarantine.queue_full",
}

/// The time between the rows of what changed, and between the rows of every count.
const CHANGED_EVERY_NS: i64 = 60 * 1_000_000_000;
const ALL_EVERY_NS: i64 = 3_600 * 1_000_000_000;

/// The counts since this engine began to run the session.
// A7.2: cold struct, size guard waived; one per session.
#[derive(Debug)]
pub struct FieldCounts {
    values: [u64; NAMES.len()],
    /// The values the last row left, with the session's time of it and of the last row of all.
    written: Option<([u64; NAMES.len()], i64, i64)>,
}

impl Default for FieldCounts {
    fn default() -> Self {
        Self {
            values: [0; NAMES.len()],
            written: None,
        }
    }
}

impl FieldCounts {
    pub fn get(&self, count: Count) -> u64 {
        self.values.get(count as usize).copied().unwrap_or(0)
    }

    pub fn set(&mut self, count: Count, value: u64) {
        if let Some(held) = self.values.get_mut(count as usize) {
            *held = value;
        }
    }

    pub fn add(&mut self, count: Count, more: u64) {
        self.set(count, self.get(count).saturating_add(more));
    }

    /// Counts alert markers that did not fit on the scope.
    pub fn omit_markers(&mut self, more: u64) {
        self.add(Count::MarkersOmitted, more);
    }

    pub fn markers_omitted(&self) -> u64 {
        self.get(Count::MarkersOmitted)
    }

    /// Takes the numbers of one frame: those it counts over the session as they are, and those
    /// of its own cycle added up.
    pub fn frame(&mut self, frame: &RegionalFrame) {
        use Count as C;
        let s = &frame.surveillance;
        self.add(C::CaNotEvaluated, s.ca_stats.not_evaluated);
        self.add(C::CaCandidatesDropped, s.ca_stats.candidates_dropped);
        self.add(C::CaUntrackedPairs, s.ca_stats.untracked_pairs);
        self.add(C::CaWorkShort, s.ca_work_short);
        self.add(C::CaInputShort, s.ca_input_short);
        if let Some(msaw) = &s.msaw {
            self.add(C::MsawOpenTableRefused, msaw.open_table_refused);
            self.add(C::MsawChartAbsent, msaw.chart_absent);
            let doubt = matches!(
                msaw.report,
                NetReport::Degraded {
                    reason: Reason::AltimeterRefused,
                    ..
                }
            );
            self.add(C::AltimeterDoubt, u64::from(doubt));
            if let Some(stats) = &msaw.stats {
                self.add(C::MsawAltMissing, stats.alt_missing);
                self.add(C::MsawProtectionLost, stats.protection_lost);
                self.add(C::MsawNoCoverage, stats.no_coverage);
                self.add(C::MsawFloorMismatch, stats.floor_mismatch);
                self.add(C::MsawQnhMissing, stats.qnh_missing);
            }
        }
        if let Some(safety) = &s.safety_stats {
            self.add(C::BannerHidden, u64::from(safety.banner_hidden));
            self.add(C::TextClipped, u64::from(safety.text_clipped));
            let under = u64::from(safety.targets_under_banner);
            self.add(C::TargetsUnderBanner, under);
        }
        if let Some(traffic) = &s.traffic_stats {
            self.add(C::TrafficRefused, u64::from(traffic.refused));
        }
        let t = &s.tracker_stats;
        self.set(C::TrackerRefused, t.refused.iter().sum());
        self.set(C::TrackerCapacityRefused, t.capacity_refused);
        self.set(C::TrackerNumericalRefused, t.numerical_refused);
        self.set(C::TrackerRowsUnrepresentable, t.rows_unrepresentable);
        self.set(C::TrackerRowsUncertain, t.rows_uncertain);
        self.set(C::TrackerNanCovariance, t.nan_covariance);
        self.set(C::TrackerLateWindow, t.late_window);
        self.set(C::TrackerDuplicates, t.duplicates);
        self.set(C::TrackerTicksSkipped, t.ticks_skipped);
        self.set(C::TrackerTimeFutureDropped, t.time_future_dropped);
        self.set(C::TrackerJumpRejected, t.jump_rejected);
        self.set(C::TrackerResyncs, t.resyncs);
        self.set(C::TrackerPoolRefused, t.pool_refused);
        self.set(C::TrackerFloodHeld, t.flood_held);
        self.set(C::TrackerIdentConflicts, t.ident_conflicts);
        self.set(C::MeasurementRejections, s.measurement_rejections);
        self.set(C::AltitudeOutOfRange, s.altitude_out_of_range);
        let f = &frame.flight_report;
        self.set(C::FlightRefused, f.refused_by_operation_reason.iter().sum());
        self.set(C::FlightConflicts, f.conflicts_by_kind.iter().sum());
        self.set(C::FlightHandoffBreaks, f.feed_handoff_breaks.iter().sum());
        self.set(C::FlightAdapterRefusals, f.adapter.adapter_refusals);
        self.set(C::FlightSourceMismatch, f.adapter.source_mismatch_refusals);
        self.set(C::FlightInvalidTimestamps, f.adapter.invalid_timestamps);
        self.set(C::NamAbiRefused, frame.nam_abi_refused_after_transfer);
        self.set(C::NamNoticesOverwritten, frame.nam_notices_overwritten);
        let sources = frame.quarantine.source_stats.iter();
        let full = sources.map(|one| one.queue_full_manual_events).sum();
        self.set(C::QuarantineQueueFull, full);
    }

    /// Takes what the runtime holds beside its frames: the rows set aside, the pairs the wake
    /// check left out of the newest frame, the display's reports and the neighbours' links.
    pub fn runtime(&mut self, runtime: &mut RegionalRuntime) {
        use Count as C;
        let (rows, unlisted) = regional_rejected_rows(runtime);
        let listed = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        self.set(C::RowsSetAside, listed.saturating_add(unlisted));
        let reports = runtime.display_report_counts();
        self.set(C::TextStated, reports.text_stated);
        self.set(C::TextBelowFloor, reports.text_below_floor_frames);
        self.set(C::ReportsRefused, reports.refused.iter().sum());
        self.set(C::ReportsLate, reports.late);
        self.set(C::RequiredNotPresented, reports.not_presented.iter().sum());
        self.set(C::AuralNotShown, reports.aural_not_shown_frames);
        self.set(C::AuralWithoutAlert, reports.aural_without_alert_frames);
        let Some(held) = regional_neighbours(runtime) else {
            return;
        };
        let bridge = &held.bridge;
        let links = (0..bridge.neighbour_count()).filter_map(|n| bridge.link_counters(n));
        let (mut differs, mut failed) = (0u64, 0u64);
        for link in links {
            differs = differs.saturating_add(link.coordination_peer_state_differs);
            let ended = link.exchanges_failed_no_answer + link.exchanges_failed_link_lost;
            failed = failed.saturating_add(ended + link.exchanges_rejected);
        }
        self.set(C::PeerStateDiffers, differs);
        self.set(C::ExchangesFailed, failed);
    }

    /// Whether a row is due at the session's time `now_ns`: at the start, and each minute after.
    pub fn due(&self, now_ns: i64) -> bool {
        self.written
            .is_none_or(|(_, at, _)| now_ns.saturating_sub(at) >= CHANGED_EVERY_NS)
    }

    /// The journal's row at `now_ns`: every count at the start, once an hour and at the `close`,
    /// else those that have changed since the last row; none where nothing has.
    pub fn row(&mut self, now_ns: i64, close: bool) -> Option<String> {
        let (last, all_at) = match self.written {
            Some((last, _, all_at)) => (Some(last), all_at),
            None => (None, now_ns),
        };
        let all = close || last.is_none() || now_ns.saturating_sub(all_at) >= ALL_EVERY_NS;
        let fields: String = NAMES
            .iter()
            .zip(self.values)
            .enumerate()
            .filter(|(i, (_, value))| {
                all || last.and_then(|last| last.get(*i).copied()) != Some(*value)
            })
            .map(|(_, (name, value))| format!("\t{name}={value}"))
            .collect();
        let all_at = if all { now_ns } else { all_at };
        self.written = Some((self.values, now_ns, all_at));
        let at_s = now_ns / 1_000_000_000;
        (!fields.is_empty()).then(|| format!("COUNTS\t{at_s}{fields}"))
    }
}

#[cfg(test)]
#[path = "field_counts_tests.rs"]
mod tests;
