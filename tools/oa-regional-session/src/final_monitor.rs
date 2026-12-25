//! The parallel-final monitor in the regional session. The pairs, their NTZ width and their timing
//! come from the issued adaptation (`OAFM-1`, `oa_runway::adaptation`); the runway geometry comes
//! from the landing thresholds of the adapted NASR/CIFP model. On every tracker frame each pair
//! is handed the tracks on its final segment and its alerts and degraded aircraft go to the
//! display. A session with no pair runs no monitor and says so on every frame.

use crate::surveillance::{on_ground_at, ObservedTrack, ProductAvailability, SurveillanceFrame};
use oa_airspace::model::{point_kind, str_or_empty, Model};
use oa_runway::adaptation::{
    prepare_threshold_pair, reciprocal_end, FinalAdaptation, PairSpec, ThresholdEnd,
};
use oa_runway::final_monitor as core;
use oa_runway::plane::{plane_new, to_local, true_velocity_to_local, Geo, Plane};
use oa_runway::runway::EndName;

/// Marker rows reserved for one pair: two finals of at most eight aircraft each on the segment.
/// Our own capacity choice; an aircraft beyond it is counted in the `FINAL +n NOT SHOWN` row, and
/// the monitor still evaluates it (its own bound is [`core::MAX_TRACKS`] per pair).
pub const FINAL_MARKER_ROWS_PER_PAIR: usize = 16;

/// The tracker's output period. The monitor is evaluated on every tracker frame, so a configured
/// evaluation interval above it would skip frames and is refused at startup.
const TRACKER_OUTPUT_PERIOD_NS: u64 = 1_000_000_000;

/// Whether the monitor ran on a frame, and if not why not. `NotConfigured` is not an empty
/// healthy result: the session names no pair and no monitor runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalMonitorStatus {
    NotConfigured,
    Available,
    Degraded(FinalMonitorDegradation),
}

/// Why the monitor could not evaluate a pair on a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalMonitorDegradation {
    /// The frame carries no tracker product: the surveillance feed is lost or withheld.
    SurveillanceUnavailable,
    /// More tracks on the segment than the core takes in one update: those farthest from the
    /// threshold along the course are left out, the nearest are judged.
    OverCapacity,
    /// A track that could be in the zone has an uncertainty above the pair's adapted clearance,
    /// so it is not monitored; the other tracks are.
    UnusableUncertainty,
    /// A selected prediction is 4.8 s old or older.
    StalePrediction,
    /// The frames themselves are more than 4.8 s apart.
    InputCadence,
    StalePredictionAndInputCadence,
    /// A track could not be placed in the pair's plane, or its time is invalid.
    InvalidPrediction,
    /// The core refused the update for another reason, or its output could not be read.
    CoreRefusal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalFinalMonitorAlert {
    pub address: u32,
    pub pair_id: core::FinalPairId,
    pub severity: core::FinalSeverity,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub seconds_to_entry_milli: u32,
}

/// An aircraft on a pair's final segment the monitor could not evaluate on this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalFinalMonitorDegradedTrack {
    pub address: u32,
    pub pair_id: core::FinalPairId,
    pub lat_e7: i32,
    pub lon_e7: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalFinalMonitorTiming {
    pub observed_input_interval_ns: u64,
    pub observed_evaluation_interval_ns: u64,
    pub prediction_age_ns: u64,
}

/// One pair's result on one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalFinalMonitorPair {
    pub id: core::FinalPairId,
    pub status: FinalMonitorStatus,
    /// Tracks on the pair's final segment handed to the monitor.
    pub tracks: u16,
    /// Tracks in the pair's final corridor left out because their own report puts them on the
    /// ground (OA-CA-079): not handed to the monitor, and not counted in `tracks`.
    pub on_ground: u16,
    /// Tracks left out of the evaluation, and shown as not monitored, because their uncertainty
    /// exceeds the pair's adapted clearance.
    pub unusable_uncertainty: u16,
    /// Tracks left out of the evaluation, and shown as not monitored, because their prediction
    /// is 4.8 s old or older.
    pub stale: u16,
    /// Tracks left out of the evaluation, and shown as not monitored, because the segment holds
    /// more than the core takes in one update.
    pub over_capacity: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionalFinalMonitorFrame {
    /// `Degraded` when any pair is; the first degraded pair gives the reason.
    pub status: FinalMonitorStatus,
    pub pairs: Vec<RegionalFinalMonitorPair>,
    /// One per aircraft: its most severe alert over every pair.
    pub alerts: Vec<RegionalFinalMonitorAlert>,
    /// Aircraft on a degraded pair's segment with no alert from another pair.
    pub degraded: Vec<RegionalFinalMonitorDegradedTrack>,
    /// The longest intervals and the oldest prediction over the pairs that ran.
    pub timing: Option<RegionalFinalMonitorTiming>,
    /// Renderer accounting for omitted markers; the raw lists above stay complete.
    pub display_stats: Option<oa_display::core::alert_markers::MarkerStats>,
}

impl RegionalFinalMonitorFrame {
    pub(crate) fn not_configured() -> Self {
        Self {
            status: FinalMonitorStatus::NotConfigured,
            pairs: Vec::new(),
            alerts: Vec::new(),
            degraded: Vec::new(),
            timing: None,
            display_stats: None,
        }
    }

    pub(crate) fn checkpoint(&self) -> Result<Self, String> {
        Ok(Self {
            status: self.status,
            pairs: crate::checkpoint::clone_vec(&self.pairs, self.pairs.capacity())?,
            alerts: crate::checkpoint::clone_vec(&self.alerts, self.alerts.capacity())?,
            degraded: crate::checkpoint::clone_vec(&self.degraded, self.degraded.capacity())?,
            timing: self.timing,
            display_stats: self.display_stats,
        })
    }

    /// The aircraft left out of the evaluation on this frame, by reason, summed over the pairs.
    pub(crate) fn not_monitored(&self) -> oa_display::core::alert_markers::FinalNotMonitored {
        let sum = |count: fn(&RegionalFinalMonitorPair) -> u16| {
            self.pairs
                .iter()
                .fold(0u16, |total, pair| total.saturating_add(count(pair)))
        };
        oa_display::core::alert_markers::FinalNotMonitored {
            stale: sum(|pair| pair.stale),
            uncertain: sum(|pair| pair.unusable_uncertainty),
            capacity: sum(|pair| pair.over_capacity),
        }
    }

    /// The display packets: one marker per alerting aircraft and one protection-lost marker per
    /// degraded aircraft, in increasing address order as the marker validation requires (an
    /// aircraft is never both: `list_degraded` leaves an alerting one out). Every marker has a
    /// known position.
    pub(crate) fn markers(
        &self,
    ) -> Result<Vec<oa_display::core::alert_markers::FinalMonitorMarker>, String> {
        use oa_display::core::alert_markers::{FinalMonitorMarker, FinalMonitorSeverity};
        let mut markers = Vec::new();
        markers
            .try_reserve_exact(self.alerts.len())
            .and_then(|()| markers.try_reserve(self.degraded.len()))
            .map_err(|_| "final-monitor marker allocation refused")?;
        for alert in &self.alerts {
            markers.push(FinalMonitorMarker {
                address: alert.address,
                lat_e7: alert.lat_e7,
                lon_e7: alert.lon_e7,
                severity: alert.severity as u8,
                position_known: 1,
                reserved: [0; 2],
            });
        }
        for track in &self.degraded {
            markers.push(FinalMonitorMarker {
                address: track.address,
                lat_e7: track.lat_e7,
                lon_e7: track.lon_e7,
                severity: FinalMonitorSeverity::ProtectionLost as u8,
                position_known: 1,
                reserved: [0; 2],
            });
        }
        // The alerts and the degraded aircraft are each in address order, but not together.
        markers.sort_by_key(|marker| marker.address);
        Ok(markers)
    }
}

/// One adapted pair with its geometry, plane and timing state.
#[derive(Clone)]
struct ConfiguredPair {
    spec: PairSpec,
    pair: core::FinalPair,
    plane: Plane,
    state: core::FinalMonitorState,
    /// The alerts of the last due evaluation, shown again on a frame that is not due.
    latest: Vec<RegionalFinalMonitorAlert>,
    loss: Option<FinalMonitorDegradation>,
}

/// A track on a pair's segment, in the pair's plane.
#[derive(Clone, Copy)]
struct FeedTrack {
    address: u32,
    east_m: f64,
    north_m: f64,
    velocity_east_mps: f64,
    velocity_north_mps: f64,
    r95_m: f64,
    lat_e7: i32,
    lon_e7: i32,
    newest_source_ns: i64,
}

struct PairFrame {
    status: FinalMonitorStatus,
    alerts: Vec<RegionalFinalMonitorAlert>,
    degraded: Vec<RegionalFinalMonitorDegradedTrack>,
    timing: Option<RegionalFinalMonitorTiming>,
    tracks: u16,
    on_ground: u16,
    unusable_uncertainty: u16,
    stale: u16,
    over_capacity: u16,
}

mod bytes;

/// The session's monitor: every adapted pair, or none.
pub struct FinalMonitorSession {
    pairs: Vec<ConfiguredPair>,
    marker_budget: usize,
    /// SHA-256 of the exact adaptation bytes the pairs came from.
    adaptation_sha256: Option<[u8; 32]>,
}

fn end_text(name: EndName) -> String {
    name.iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| char::from(*byte))
        .collect()
}

/// The one landing threshold of an airport's runway end in the adapted model.
fn model_threshold(model: &Model, airport: &str, end: EndName) -> Result<Geo, String> {
    let wanted = end_text(end);
    let mut found = None;
    for (index, kind) in model.points.kind.iter().enumerate() {
        if *kind != point_kind::THRESHOLD {
            continue;
        }
        let name_matches = model
            .points
            .ident
            .get(index)
            .is_some_and(|ident| str_or_empty(&model.strings, *ident) == wanted);
        let airport_matches = model
            .points
            .scope
            .get(index)
            .is_some_and(|scope| str_or_empty(&model.strings, *scope) == airport);
        if !name_matches || !airport_matches {
            continue;
        }
        let (Some(lat), Some(lon)) = (model.points.lat.get(index), model.points.lon.get(index))
        else {
            return Err("adapted model threshold columns disagree".into());
        };
        if found
            .replace(Geo {
                lat_deg: f64::from(*lat) / 1.0e7,
                lon_deg: f64::from(*lon) / 1.0e7,
            })
            .is_some()
        {
            return Err(format!(
                "the adapted model holds more than one landing threshold for {airport} {wanted}"
            ));
        }
    }
    found.ok_or_else(|| {
        format!("the adapted model holds no landing threshold for {airport} {wanted}")
    })
}

fn threshold_end(
    model: &Model,
    airport: &str,
    runway_id: u32,
    end: EndName,
) -> Result<ThresholdEnd, String> {
    let opposite = reciprocal_end(end).ok_or_else(|| {
        format!(
            "{airport} {} has no reciprocal end to give its runway direction",
            end_text(end)
        )
    })?;
    Ok(ThresholdEnd {
        runway_id,
        end_name: end,
        threshold: model_threshold(model, airport, end)?,
        opposite: model_threshold(model, airport, opposite)?,
    })
}

fn configure_pair(
    model: &Model,
    spec: &PairSpec,
    runway_ids: (u32, u32),
) -> Result<ConfiguredPair, String> {
    let label = format!(
        "final-monitor pair {} {}/{}",
        spec.airport_str(),
        end_text(spec.first_end),
        end_text(spec.second_end)
    );
    if spec.config.update_ns > TRACKER_OUTPUT_PERIOD_NS {
        return Err(format!(
            "{label} refused: update interval {} ms is above the tracker output period of {} ms, so frames would be skipped",
            spec.config.update_ns / 1_000_000,
            TRACKER_OUTPUT_PERIOD_NS / 1_000_000
        ));
    }
    let first = threshold_end(model, spec.airport_str(), runway_ids.0, spec.first_end)
        .map_err(|reason| format!("{label} refused: {reason}"))?;
    let second = threshold_end(model, spec.airport_str(), runway_ids.1, spec.second_end)
        .map_err(|reason| format!("{label} refused: {reason}"))?;
    let pair = prepare_threshold_pair(first, second, spec.extension_m, spec.config)
        .map_err(|error| format!("{label} refused: {}", error.reason()))?;
    let origin = pair
        .projection_origin
        .ok_or_else(|| format!("{label} refused: the pair has no projection origin"))?;
    let plane = plane_new(origin.lat_deg, origin.lon_deg)
        .ok_or_else(|| format!("{label} refused: the projection plane is invalid"))?;
    // The core validates a pair's geometry against its own limits on the first update; do it now
    // with no tracks, so a pair it would refuse refuses the session start and not the first frame.
    let mut probe = core::FinalMonitorState::new();
    let mut none_u32: [u32; 0] = [];
    let mut none_ids: [core::FinalPairId; 0] = [];
    let mut none_severity: [core::FinalSeverity; 0] = [];
    let mut none_i32_a: [i32; 0] = [];
    let mut none_i32_b: [i32; 0] = [];
    let mut none_time: [u32; 0] = [];
    let empty_f64: [f64; 0] = [];
    let empty_i32: [i32; 0] = [];
    let empty_u32: [u32; 0] = [];
    core::update(
        pair,
        &mut probe,
        1,
        1,
        core::PredictedTracks {
            addresses: &empty_u32,
            east_m: &empty_f64,
            north_m: &empty_f64,
            velocity_east_mps: &empty_f64,
            velocity_north_mps: &empty_f64,
            r95_m: &empty_f64,
            lat_e7: &empty_i32,
            lon_e7: &empty_i32,
        },
        core::FinalAlertBuffer {
            addresses: &mut none_u32,
            pair_ids: &mut none_ids,
            severity: &mut none_severity,
            lat_e7: &mut none_i32_a,
            lon_e7: &mut none_i32_b,
            seconds_to_entry_milli: &mut none_time,
        },
    )
    .map_err(|error| format!("{label} refused by the monitor core: {error:?}"))?;
    Ok(ConfiguredPair {
        spec: *spec,
        pair,
        plane,
        state: core::FinalMonitorState::new(),
        latest: Vec::new(),
        loss: None,
    })
}

fn degradation(result: core::UpdateResult) -> FinalMonitorDegradation {
    match (result.input_cadence_degraded, result.prediction_stale) {
        (true, true) => FinalMonitorDegradation::StalePredictionAndInputCadence,
        (true, false) => FinalMonitorDegradation::InputCadence,
        (false, true) => FinalMonitorDegradation::StalePrediction,
        (false, false) => FinalMonitorDegradation::CoreRefusal,
    }
}

impl ConfiguredPair {
    /// The tracks on the pair's segment, sorted by address, or why they cannot be handed over.
    fn feed(
        &self,
        tracks: &[ObservedTrack],
        ground: &[u8],
    ) -> Result<Vec<FeedTrack>, FinalMonitorDegradation> {
        let mut feed = Vec::new();
        feed.try_reserve_exact(tracks.len())
            .map_err(|_| FinalMonitorDegradation::CoreRefusal)?;
        for (row, track) in tracks.iter().enumerate() {
            if track.address == 0 {
                return Err(FinalMonitorDegradation::InvalidPrediction);
            }
            // An aircraft whose own report puts it on the ground is not on the final (OA-CA-079):
            // one that has landed or not yet left rests inside the corridor and is no approach.
            if on_ground_at(ground, row) {
                continue;
            }
            let geo = Geo {
                lat_deg: f64::from(track.lat_e7) / 1.0e7,
                lon_deg: f64::from(track.lon_e7) / 1.0e7,
            };
            // A position beyond the plane's extent is beyond the segment: it cannot alert.
            let Some(local) = to_local(&self.plane, geo) else {
                continue;
            };
            if !core::in_final_corridor(&self.pair, local.east_m, local.north_m) {
                continue;
            }
            if track.newest_source_ns < 0 {
                return Err(FinalMonitorDegradation::InvalidPrediction);
            }
            let velocity = true_velocity_to_local(
                &self.plane,
                geo,
                f64::from(track.east_mmps) / 1000.0,
                f64::from(track.north_mmps) / 1000.0,
            )
            .ok_or(FinalMonitorDegradation::InvalidPrediction)?;
            feed.push(FeedTrack {
                address: track.address,
                east_m: local.east_m,
                north_m: local.north_m,
                velocity_east_mps: velocity.east_m,
                velocity_north_mps: velocity.north_m,
                r95_m: f64::from(track.r95_mm) / 1000.0,
                lat_e7: track.lat_e7,
                lon_e7: track.lon_e7,
                newest_source_ns: track.newest_source_ns,
            });
        }
        feed.sort_by_key(|track| track.address);
        if feed.windows(2).any(|rows| {
            rows.first()
                .zip(rows.get(1))
                .is_some_and(|(left, right)| left.address == right.address)
        }) {
            return Err(FinalMonitorDegradation::InvalidPrediction);
        }
        Ok(feed)
    }

    fn degrade(
        &mut self,
        reason: FinalMonitorDegradation,
        feed: &[FeedTrack],
        timing: Option<RegionalFinalMonitorTiming>,
    ) -> PairFrame {
        self.latest.clear();
        self.loss = Some(reason);
        PairFrame {
            status: FinalMonitorStatus::Degraded(reason),
            alerts: Vec::new(),
            degraded: feed
                .iter()
                .map(|track| RegionalFinalMonitorDegradedTrack {
                    address: track.address,
                    pair_id: self.pair.id,
                    lat_e7: track.lat_e7,
                    lon_e7: track.lon_e7,
                })
                .collect(),
            timing,
            tracks: u16::try_from(feed.len()).unwrap_or(u16::MAX),
            on_ground: 0,
            unusable_uncertainty: 0,
            stale: 0,
            over_capacity: 0,
        }
    }

    /// One frame for this pair. An aircraft whose newest prediction input is older than 4.8 s is
    /// degraded on its own: it is left out of the evaluation and listed, so a stale aircraft can
    /// neither suppress the alerts of a fresh one nor be shown as healthy. The fresh aircraft are
    /// evaluated and any alert they have is kept. An aircraft whose uncertainty is above the
    /// pair's adapted clearance is treated the same way, counted by itself, so one report of poor
    /// quality cannot blind the monitor for the others. The pair is then not shown healthy when
    /// such an aircraft could be in the zone.
    #[cfg(test)]
    fn evaluate(
        &mut self,
        time_ns: i64,
        tracks: &[ObservedTrack],
        surveillance_unavailable: bool,
    ) -> PairFrame {
        self.evaluate_with_ground(time_ns, tracks, &[], surveillance_unavailable)
    }

    /// [`Self::evaluate`] with the frame's ground column (one byte for each track, in its order).
    fn evaluate_with_ground(
        &mut self,
        time_ns: i64,
        tracks: &[ObservedTrack],
        ground: &[u8],
        surveillance_unavailable: bool,
    ) -> PairFrame {
        let mut frame = self.evaluate_feed(time_ns, tracks, ground, surveillance_unavailable);
        frame.on_ground = self.count_on_ground(tracks, ground);
        frame
    }

    /// The tracks in the pair's final corridor whose own report puts them on the ground: the ones
    /// [`Self::feed`] leaves out for it (OA-CA-079).
    fn count_on_ground(&self, tracks: &[ObservedTrack], ground: &[u8]) -> u16 {
        let count = tracks
            .iter()
            .enumerate()
            .filter(|(row, _)| on_ground_at(ground, *row))
            .filter(|(_, track)| {
                to_local(
                    &self.plane,
                    Geo {
                        lat_deg: f64::from(track.lat_e7) / 1.0e7,
                        lon_deg: f64::from(track.lon_e7) / 1.0e7,
                    },
                )
                .is_some_and(|local| {
                    core::in_final_corridor(&self.pair, local.east_m, local.north_m)
                })
            })
            .count();
        u16::try_from(count).unwrap_or(u16::MAX)
    }

    fn evaluate_feed(
        &mut self,
        time_ns: i64,
        tracks: &[ObservedTrack],
        ground: &[u8],
        surveillance_unavailable: bool,
    ) -> PairFrame {
        if surveillance_unavailable {
            return self.degrade(FinalMonitorDegradation::SurveillanceUnavailable, &[], None);
        }
        let feed = match self.feed(tracks, ground) {
            Ok(feed) => feed,
            Err(reason) => return self.degrade(reason, &[], None),
        };
        let Ok(now_ns) = u64::try_from(time_ns) else {
            return self.degrade(FinalMonitorDegradation::InvalidPrediction, &feed, None);
        };
        let (stale, live): (Vec<FeedTrack>, Vec<FeedTrack>) = feed
            .iter()
            .partition(|track| prediction_age_ns(now_ns, track) > core::DEGRADED_AFTER_NS);
        let (unusable, usable): (Vec<FeedTrack>, Vec<FeedTrack>) = live
            .iter()
            .partition(|track| uncertainty_unusable(&self.pair, track.r95_m));
        let (fresh, over) = split_over_capacity(&self.pair, usable);
        let mut result = self.evaluate_fresh(now_ns, &fresh);
        if stale.is_empty() && unusable.is_empty() && over.is_empty() {
            return result;
        }
        if !stale.is_empty() {
            let oldest = stale
                .iter()
                .map(|track| prediction_age_ns(now_ns, track))
                .max()
                .unwrap_or(0);
            result.timing = longer(
                result.timing,
                Some(RegionalFinalMonitorTiming {
                    observed_input_interval_ns: 0,
                    observed_evaluation_interval_ns: 0,
                    prediction_age_ns: oldest,
                }),
            );
        }
        if result.status == FinalMonitorStatus::Available {
            if !stale.is_empty() {
                result.status =
                    FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction);
            } else if !over.is_empty() {
                result.status = FinalMonitorStatus::Degraded(FinalMonitorDegradation::OverCapacity);
            } else if unusable.iter().any(|track| near_ntz(&self.pair, track)) {
                result.status =
                    FinalMonitorStatus::Degraded(FinalMonitorDegradation::UnusableUncertainty);
            }
        }
        result.tracks = u16::try_from(feed.len()).unwrap_or(u16::MAX);
        result.unusable_uncertainty = u16::try_from(unusable.len()).unwrap_or(u16::MAX);
        result.stale = u16::try_from(stale.len()).unwrap_or(u16::MAX);
        result.over_capacity = u16::try_from(over.len()).unwrap_or(u16::MAX);
        result
            .degraded
            .extend(stale.iter().chain(&unusable).chain(&over).map(|track| {
                RegionalFinalMonitorDegradedTrack {
                    address: track.address,
                    pair_id: self.pair.id,
                    lat_e7: track.lat_e7,
                    lon_e7: track.lon_e7,
                }
            }));
        result
    }

    /// The core update on the fresh aircraft, and the frame it gives. With none the core still
    /// runs so its input clock and cadence check see every frame.
    fn evaluate_fresh(&mut self, now_ns: u64, feed: &[FeedTrack]) -> PairFrame {
        let report_ns = feed
            .iter()
            .filter_map(|track| u64::try_from(track.newest_source_ns).ok())
            .min()
            .unwrap_or(now_ns);
        let columns = Columns::new(feed);
        let rows = feed.len();
        let mut out = AlertColumns::new(self.pair.id, rows);
        let result = core::update(
            self.pair,
            &mut self.state,
            now_ns,
            report_ns,
            columns.as_tracks(),
            out.as_buffer(),
        );
        let result = match result {
            Ok(result) => result,
            Err(core::UpdateError::UnusableUncertainty) => {
                return self.degrade(FinalMonitorDegradation::UnusableUncertainty, feed, None);
            }
            Err(_) => return self.degrade(FinalMonitorDegradation::CoreRefusal, feed, None),
        };
        let timing = Some(RegionalFinalMonitorTiming {
            observed_input_interval_ns: result.observed_input_interval_ns,
            observed_evaluation_interval_ns: result.observed_interval_ns,
            prediction_age_ns: result.prediction_age_ns,
        });
        if result.degraded {
            return self.degrade(degradation(result), feed, timing);
        }
        if result.due {
            match out.alerts(usize::from(result.alerts)) {
                Some(latest) => {
                    self.latest = latest;
                    self.loss = None;
                }
                None => return self.degrade(FinalMonitorDegradation::CoreRefusal, feed, timing),
            }
        } else if let Some(reason) = self.loss {
            return PairFrame {
                status: FinalMonitorStatus::Degraded(reason),
                alerts: Vec::new(),
                degraded: Vec::new(),
                timing,
                tracks: u16::try_from(rows).unwrap_or(u16::MAX),
                on_ground: 0,
                unusable_uncertainty: 0,
                stale: 0,
                over_capacity: 0,
            };
        }
        PairFrame {
            status: FinalMonitorStatus::Available,
            alerts: self.latest.clone(),
            degraded: Vec::new(),
            timing,
            tracks: u16::try_from(rows).unwrap_or(u16::MAX),
            on_ground: 0,
            unusable_uncertainty: 0,
            stale: 0,
            over_capacity: 0,
        }
    }
}

/// The tracks the core takes and those it cannot: with more than [`core::MAX_TRACKS`], the
/// nearest to the landing threshold along the course (ties by address) are kept, in address
/// order, and the rest are returned to be listed.
fn split_over_capacity(
    pair: &core::FinalPair,
    mut tracks: Vec<FeedTrack>,
) -> (Vec<FeedTrack>, Vec<FeedTrack>) {
    if tracks.len() <= core::MAX_TRACKS {
        return (tracks, Vec::new());
    }
    let to_threshold = |track: &FeedTrack| {
        let along = (track.east_m - pair.origin.east_m) * pair.axis_east
            + (track.north_m - pair.origin.north_m) * pair.axis_north;
        (pair.course_length_m * 0.5 - along).abs()
    };
    tracks.sort_by(|a, b| {
        oa_math::cmp_canon_f64(to_threshold(a), to_threshold(b)).then(a.address.cmp(&b.address))
    });
    let over = tracks.split_off(core::MAX_TRACKS);
    tracks.sort_by_key(|track| track.address);
    (tracks, over)
}

/// Whether a track's uncertainty is too large for the core to judge it: above the pair's adapted
/// clearance. A value at the clearance is judged; the core refuses the same values above it.
fn uncertainty_unusable(pair: &core::FinalPair, r95_m: f64) -> bool {
    r95_m > pair.max_r95_m
}

/// The margin the core adds to the zone half-width and the track's R95 when it asks whether the
/// track is inside the zone.
const NTZ_MARGIN_M: f64 = 1.5;

/// Whether a track that cannot be judged could be in the zone: its R95 envelope, widened as the
/// core widens it, reaches the zone on either side of the middle line.
fn near_ntz(pair: &core::FinalPair, track: &FeedTrack) -> bool {
    let across = (track.east_m - pair.origin.east_m) * pair.normal_east
        + (track.north_m - pair.origin.north_m) * pair.normal_north;
    across.abs() <= pair.ntz_half_width_m + track.r95_m + NTZ_MARGIN_M
}

/// How old a track's newest prediction input is at `now_ns`.
fn prediction_age_ns(now_ns: u64, track: &FeedTrack) -> u64 {
    now_ns.saturating_sub(u64::try_from(track.newest_source_ns).unwrap_or(0))
}

/// The structure-of-arrays the monitor core reads, built from the aircraft on the segment.
struct Columns {
    addresses: Vec<u32>,
    east_m: Vec<f64>,
    north_m: Vec<f64>,
    velocity_east_mps: Vec<f64>,
    velocity_north_mps: Vec<f64>,
    r95_m: Vec<f64>,
    lat_e7: Vec<i32>,
    lon_e7: Vec<i32>,
}

impl Columns {
    fn new(feed: &[FeedTrack]) -> Self {
        Self {
            addresses: feed.iter().map(|track| track.address).collect(),
            east_m: feed.iter().map(|track| track.east_m).collect(),
            north_m: feed.iter().map(|track| track.north_m).collect(),
            velocity_east_mps: feed.iter().map(|track| track.velocity_east_mps).collect(),
            velocity_north_mps: feed.iter().map(|track| track.velocity_north_mps).collect(),
            r95_m: feed.iter().map(|track| track.r95_m).collect(),
            lat_e7: feed.iter().map(|track| track.lat_e7).collect(),
            lon_e7: feed.iter().map(|track| track.lon_e7).collect(),
        }
    }

    fn as_tracks(&self) -> core::PredictedTracks<'_> {
        core::PredictedTracks {
            addresses: &self.addresses,
            east_m: &self.east_m,
            north_m: &self.north_m,
            velocity_east_mps: &self.velocity_east_mps,
            velocity_north_mps: &self.velocity_north_mps,
            r95_m: &self.r95_m,
            lat_e7: &self.lat_e7,
            lon_e7: &self.lon_e7,
        }
    }
}

/// The caller-owned alert output the core fills, one slot per aircraft handed to it.
struct AlertColumns {
    addresses: Vec<u32>,
    pair_ids: Vec<core::FinalPairId>,
    severity: Vec<core::FinalSeverity>,
    lat_e7: Vec<i32>,
    lon_e7: Vec<i32>,
    seconds_to_entry_milli: Vec<u32>,
}

impl AlertColumns {
    fn new(id: core::FinalPairId, rows: usize) -> Self {
        Self {
            addresses: vec![0; rows],
            pair_ids: vec![id; rows],
            severity: vec![core::FinalSeverity::Caution; rows],
            lat_e7: vec![0; rows],
            lon_e7: vec![0; rows],
            seconds_to_entry_milli: vec![0; rows],
        }
    }

    fn as_buffer(&mut self) -> core::FinalAlertBuffer<'_> {
        core::FinalAlertBuffer {
            addresses: &mut self.addresses,
            pair_ids: &mut self.pair_ids,
            severity: &mut self.severity,
            lat_e7: &mut self.lat_e7,
            lon_e7: &mut self.lon_e7,
            seconds_to_entry_milli: &mut self.seconds_to_entry_milli,
        }
    }

    /// The first `count` alerts the core wrote, or `None` if a column is shorter than that.
    fn alerts(&self, count: usize) -> Option<Vec<RegionalFinalMonitorAlert>> {
        let mut alerts = Vec::new();
        alerts.try_reserve_exact(count).ok()?;
        for index in 0..count {
            alerts.push(RegionalFinalMonitorAlert {
                address: *self.addresses.get(index)?,
                pair_id: *self.pair_ids.get(index)?,
                severity: *self.severity.get(index)?,
                lat_e7: *self.lat_e7.get(index)?,
                lon_e7: *self.lon_e7.get(index)?,
                seconds_to_entry_milli: *self.seconds_to_entry_milli.get(index)?,
            });
        }
        Some(alerts)
    }
}

fn longer(
    left: Option<RegionalFinalMonitorTiming>,
    right: Option<RegionalFinalMonitorTiming>,
) -> Option<RegionalFinalMonitorTiming> {
    match (left, right) {
        (Some(a), Some(b)) => Some(RegionalFinalMonitorTiming {
            observed_input_interval_ns: a
                .observed_input_interval_ns
                .max(b.observed_input_interval_ns),
            observed_evaluation_interval_ns: a
                .observed_evaluation_interval_ns
                .max(b.observed_evaluation_interval_ns),
            prediction_age_ns: a.prediction_age_ns.max(b.prediction_age_ns),
        }),
        (Some(a), None) => Some(a),
        (None, other) => other,
    }
}

/// An aircraft in two pairs shows once, at its worse alert: a warning over a caution.
fn merge_alert(alerts: &mut Vec<RegionalFinalMonitorAlert>, alert: RegionalFinalMonitorAlert) {
    match alerts.iter_mut().find(|held| held.address == alert.address) {
        Some(held) if alert.severity as u8 > held.severity as u8 => *held = alert,
        Some(_) => {}
        None => alerts.push(alert),
    }
}

/// Add each degraded aircraft once, and none that already shows an alert in another pair.
fn list_degraded(
    alerts: &[RegionalFinalMonitorAlert],
    listed: &mut Vec<RegionalFinalMonitorDegradedTrack>,
    found: Vec<RegionalFinalMonitorDegradedTrack>,
) {
    for track in found {
        let alerting = alerts.iter().any(|alert| alert.address == track.address);
        let held = listed.iter().any(|held| held.address == track.address);
        if !alerting && !held {
            listed.push(track);
        }
    }
}

impl FinalMonitorSession {
    /// A session whose adaptation names no pair: no monitor runs.
    pub fn not_configured() -> Self {
        Self {
            pairs: Vec::new(),
            marker_budget: 0,
            adaptation_sha256: None,
        }
    }

    /// Derive every adapted pair from the model's landing thresholds. The first pair the geometry
    /// or the core refuses refuses the whole session, with its reason; nothing is started on the
    /// pairs that remain. `max_markers` bounds the marker rows the profile can hold.
    pub fn configure(
        model: &Model,
        adaptation: &FinalAdaptation,
        adaptation_sha256: [u8; 32],
        max_markers: usize,
    ) -> Result<Self, String> {
        let mut pairs = Vec::new();
        pairs
            .try_reserve_exact(adaptation.pairs().len())
            .map_err(|_| "final-monitor pair allocation refused")?;
        for (index, spec) in adaptation.pairs().iter().enumerate() {
            let first = u32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(2))
                .and_then(|id| id.checked_add(1))
                .ok_or("final-monitor runway identifier overflow")?;
            pairs.push(configure_pair(model, spec, (first, first + 1))?);
        }
        if pairs.is_empty() {
            return Ok(Self {
                pairs,
                marker_budget: 0,
                adaptation_sha256: Some(adaptation_sha256),
            });
        }
        let marker_budget = pairs
            .len()
            .saturating_mul(FINAL_MARKER_ROWS_PER_PAIR)
            .min(oa_display::core::alert_markers::MAX_ALERT_MARKERS)
            .min(max_markers);
        Ok(Self {
            pairs,
            marker_budget,
            adaptation_sha256: Some(adaptation_sha256),
        })
    }

    pub fn is_configured(&self) -> bool {
        !self.pairs.is_empty()
    }

    /// The marker rows reserved for this session's alerts and degraded aircraft.
    pub fn marker_budget(&self) -> usize {
        self.marker_budget
    }

    /// The pairs' identities in adaptation order.
    pub fn pair_ids(&self) -> Vec<core::FinalPairId> {
        self.pairs.iter().map(|pair| pair.pair.id).collect()
    }

    /// The run-settings lines: that no monitor ran, or each pair with the values it ran on.
    pub fn settings_text(&self) -> String {
        if self.pairs.is_empty() {
            let mut text = String::from("FINAL_monitor\tnot configured\nFINAL_pairs\t0\n");
            if let Some(sha) = self.adaptation_sha256 {
                text.push_str(&format!(
                    "FINAL_adaptation_sha256\t{}\n",
                    oa_sha256::to_hex(&sha)
                ));
            }
            return text;
        }
        let mut text = format!(
            "FINAL_monitor\tconfigured\nFINAL_pairs\t{}\n",
            self.pairs.len()
        );
        if let Some(sha) = self.adaptation_sha256 {
            text.push_str(&format!(
                "FINAL_adaptation_sha256\t{}\n",
                oa_sha256::to_hex(&sha)
            ));
        }
        for (index, configured) in self.pairs.iter().enumerate() {
            let spec = &configured.spec;
            text.push_str(&format!(
                "FINAL_pair_{}\t{} {}/{} ntz_ft {} lookahead_ms {} update_ms {} min_separation_ft {} extension_m {}\n",
                index + 1,
                spec.airport_str(),
                end_text(spec.first_end),
                end_text(spec.second_end),
                spec.config.ntz_width_ft,
                spec.config.lookahead_ns / 1_000_000,
                spec.config.update_ns / 1_000_000,
                spec.config.minimum_separation_ft,
                spec.extension_m,
            ));
        }
        text
    }

    /// Evaluate every pair on one tracker frame, with no ground state for its tracks.
    pub fn evaluate(&mut self, frame: &SurveillanceFrame) -> RegionalFinalMonitorFrame {
        self.evaluate_with_ground(frame, &[])
    }

    /// Evaluate every pair on one tracker frame; `ground` is the frame's ground column, one byte
    /// for each track in its order (OA-CA-079).
    pub fn evaluate_with_ground(
        &mut self,
        frame: &SurveillanceFrame,
        ground: &[u8],
    ) -> RegionalFinalMonitorFrame {
        if self.pairs.is_empty() {
            return RegionalFinalMonitorFrame::not_configured();
        }
        let unavailable = frame.track_product != ProductAvailability::Available;
        let mut out = RegionalFinalMonitorFrame {
            status: FinalMonitorStatus::Available,
            pairs: Vec::with_capacity(self.pairs.len()),
            alerts: Vec::new(),
            degraded: Vec::new(),
            timing: None,
            display_stats: None,
        };
        let mut degraded = Vec::new();
        for configured in &mut self.pairs {
            let result =
                configured.evaluate_with_ground(frame.time_ns, &frame.tracks, ground, unavailable);
            out.pairs.push(RegionalFinalMonitorPair {
                id: configured.pair.id,
                status: result.status,
                tracks: result.tracks,
                on_ground: result.on_ground,
                unusable_uncertainty: result.unusable_uncertainty,
                stale: result.stale,
                over_capacity: result.over_capacity,
            });
            if out.status == FinalMonitorStatus::Available {
                out.status = result.status;
            }
            out.timing = longer(out.timing, result.timing);
            for alert in result.alerts {
                merge_alert(&mut out.alerts, alert);
            }
            degraded.extend(result.degraded);
        }
        list_degraded(&out.alerts, &mut out.degraded, degraded);
        out.alerts.sort_by_key(|alert| alert.address);
        out.degraded.sort_by_key(|track| track.address);
        out
    }

    pub(crate) fn checkpoint(&self) -> Result<Self, String> {
        let mut pairs = Vec::new();
        pairs
            .try_reserve_exact(self.pairs.len())
            .map_err(|_| "final-monitor checkpoint allocation refused")?;
        for source in &self.pairs {
            pairs.push(ConfiguredPair {
                spec: source.spec,
                pair: source.pair,
                plane: source.plane,
                state: source.state,
                latest: crate::checkpoint::clone_vec(&source.latest, source.latest.capacity())?,
                loss: source.loss,
            });
        }
        Ok(Self {
            pairs,
            marker_budget: self.marker_budget,
            adaptation_sha256: self.adaptation_sha256,
        })
    }
}

/// Test-only adapted-model builders shared by the unit and session tests, and by the measurement
/// crate's tests (`measure_access`).
#[cfg(any(test, feature = "measure"))]
#[allow(clippy::expect_used, dead_code)]
pub(crate) mod test_support {
    use oa_airspace::model::{self, Meta, Model};

    /// NASR 2026-10-29 landing thresholds of KORD (no displacement on these four ends), in E7.
    pub(crate) const KORD_THRESHOLDS_E7: [(&str, i32, i32); 4] = [
        ("27R", 420_028_308, -878_990_833),
        ("09L", 420_028_321, -879_266_761),
        ("27L", 419_839_003, -878_901_549),
        ("09R", 419_838_937, -879_315_691),
    ];

    /// An adapted model holding the given landing thresholds (airport, end, lat, lon in E7).
    pub(crate) fn model_with_thresholds(thresholds: &[(&str, &str, i32, i32)]) -> Model {
        let mut model = model::empty_model(Meta {
            nasr_effective: 20_261_029,
            cifp_cycle: 2611,
            artcc: "ZAU".to_owned(),
            buffer_m: 0,
            nasr_sha256: [0x11; 32],
            cifp_sha256: [0x22; 32],
        });
        // The model keeps its points sorted by identifier, then scope.
        let mut sorted = thresholds.to_vec();
        sorted.sort_by_key(|(airport, end, _, _)| (*end, *airport));
        for (airport, end, lat, lon) in sorted {
            let mut intern = |text: &str| {
                let index = model::StrIx::new(
                    u32::try_from(model.strings.offsets.len() - 1).expect("string index"),
                );
                model.strings.text.push_str(text);
                model
                    .strings
                    .offsets
                    .push(u32::try_from(model.strings.text.len()).expect("string length"));
                index
            };
            let ident = intern(end);
            let scope = intern(airport);
            model.points.kind.push(model::point_kind::THRESHOLD);
            model.points.lat.push(lat);
            model.points.lon.push(lon);
            model.points.elev_ft.push(model::ELEV_NONE);
            model.points.ident.push(ident);
            model.points.alt_ident.push(model::StrIx::NONE);
            model.points.region.push(model::StrIx::NONE);
            model.points.scope.push(scope);
            model.points.name.push(model::StrIx::NONE);
            model::bit_push(&mut model.points.src_nasr, true);
            model::bit_push(&mut model.points.src_cifp, false);
            model::bit_push(&mut model.points.in_area, true);
            model::bit_push(&mut model.points.cls_b, false);
            model::bit_push(&mut model.points.cls_c, false);
            model::bit_push(&mut model.points.cls_d, false);
            model::bit_push(&mut model.points.cls_e, false);
        }
        model
    }

    /// KORD with all four runway ends of the two 27/09 parallels.
    pub(crate) fn kord_model() -> Model {
        let ends: Vec<_> = KORD_THRESHOLDS_E7
            .iter()
            .map(|(end, lat, lon)| ("KORD", *end, *lat, *lon))
            .collect();
        model_with_thresholds(&ends)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::test_support::{kord_model, model_with_thresholds};
    use super::*;
    use oa_runway::adaptation::final_adaptation_parse;
    use oa_runway::plane::Local;

    const BODY: &[u8] = b"OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";

    fn pair_id() -> core::FinalPairId {
        core::FinalPairId {
            first_runway_id: 1,
            first_end_name: *b"27L",
            second_runway_id: 2,
            second_end_name: *b"27R",
        }
    }

    fn alert(address: u32, severity: core::FinalSeverity) -> RegionalFinalMonitorAlert {
        RegionalFinalMonitorAlert {
            address,
            pair_id: pair_id(),
            severity,
            lat_e7: 420_000_000 + address as i32,
            lon_e7: -878_000_000,
            seconds_to_entry_milli: 1_234,
        }
    }

    fn timing(input: u64, evaluation: u64, age: u64) -> Option<RegionalFinalMonitorTiming> {
        Some(RegionalFinalMonitorTiming {
            observed_input_interval_ns: input,
            observed_evaluation_interval_ns: evaluation,
            prediction_age_ns: age,
        })
    }

    // Mutation killed: keep the first alert of an aircraft whatever its severity, replace a
    // warning by a caution, or list one aircraft twice.
    // REQ: OA-RWY-017, OA-RWY-030
    #[test]
    fn an_aircraft_in_two_pairs_shows_once_at_its_worse_alert() {
        let mut alerts = Vec::new();
        merge_alert(&mut alerts, alert(7, core::FinalSeverity::Caution));
        merge_alert(&mut alerts, alert(8, core::FinalSeverity::Warning));
        merge_alert(&mut alerts, alert(7, core::FinalSeverity::Warning));
        merge_alert(&mut alerts, alert(8, core::FinalSeverity::Caution));
        // A second warning for the same aircraft does not replace the one held.
        let mut later = alert(8, core::FinalSeverity::Warning);
        later.seconds_to_entry_milli = 99;
        merge_alert(&mut alerts, later);
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[1].seconds_to_entry_milli, 1_234);
        assert_eq!(alerts[0].address, 7);
        assert_eq!(alerts[0].severity, core::FinalSeverity::Warning);
        assert_eq!(alerts[1].address, 8);
        assert_eq!(alerts[1].severity, core::FinalSeverity::Warning);
    }

    // Mutation killed: take the shorter interval or age, or drop one side's timing.
    // REQ: OA-RWY-016
    #[test]
    fn the_frame_timing_is_the_longest_of_each_interval_over_the_pairs() {
        assert_eq!(longer(None, None), None);
        assert_eq!(longer(timing(1, 2, 3), None), timing(1, 2, 3));
        assert_eq!(longer(None, timing(4, 5, 6)), timing(4, 5, 6));
        assert_eq!(longer(timing(1, 5, 3), timing(4, 2, 6)), timing(4, 5, 6));
        assert_eq!(longer(timing(4, 2, 6), timing(1, 5, 3)), timing(4, 5, 6));
    }

    // Mutation killed: leave the markers as the alerts and then the degraded aircraft instead of
    // in increasing address, drop a marker, or give a degraded aircraft any severity but
    // protection lost.
    // REQ: OA-RWY-017, OA-RWY-016, OA-DSP-085, OA-REG-097
    #[test]
    fn markers_are_in_increasing_address_order_when_a_degraded_aircraft_is_below_an_alert() {
        use oa_display::core::alert_markers::FinalMonitorSeverity;
        // Found on the real hour with the scope drawn: an alert at a higher address than a
        // degraded aircraft gave a list the marker validation refused, which failed the session.
        let frame = RegionalFinalMonitorFrame {
            status: FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction),
            pairs: Vec::new(),
            alerts: vec![alert(11_027_116, core::FinalSeverity::Warning)],
            degraded: vec![
                RegionalFinalMonitorDegradedTrack {
                    address: 10_561_721,
                    pair_id: pair_id(),
                    lat_e7: 419_900_000,
                    lon_e7: -878_100_000,
                },
                RegionalFinalMonitorDegradedTrack {
                    address: 11_372_458,
                    pair_id: pair_id(),
                    lat_e7: 419_900_000,
                    lon_e7: -878_200_000,
                },
            ],
            timing: None,
            display_stats: None,
        };
        let markers = frame.markers().unwrap();
        let view: Vec<(u32, u8)> = markers.iter().map(|m| (m.address, m.severity)).collect();
        assert_eq!(
            view,
            [
                (10_561_721, FinalMonitorSeverity::ProtectionLost as u8),
                (11_027_116, FinalMonitorSeverity::Warning as u8),
                (11_372_458, FinalMonitorSeverity::ProtectionLost as u8),
            ]
        );
    }

    // REQ: OA-RWY-017, OA-RWY-016, OA-DSP-085
    #[test]
    fn markers_carry_each_alert_then_each_degraded_aircraft() {
        use oa_display::core::alert_markers::FinalMonitorSeverity;
        let frame = RegionalFinalMonitorFrame {
            status: FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction),
            pairs: Vec::new(),
            alerts: vec![
                alert(5, core::FinalSeverity::Caution),
                alert(6, core::FinalSeverity::Warning),
            ],
            degraded: vec![RegionalFinalMonitorDegradedTrack {
                address: 9,
                pair_id: pair_id(),
                lat_e7: 419_900_000,
                lon_e7: -878_100_000,
            }],
            timing: None,
            display_stats: None,
        };
        let markers = frame.markers().unwrap();
        let view: Vec<_> = markers
            .iter()
            .map(|marker| {
                (
                    marker.address,
                    marker.lat_e7,
                    marker.lon_e7,
                    marker.severity,
                    marker.position_known,
                )
            })
            .collect();
        assert_eq!(
            view,
            [
                (
                    5,
                    420_000_005,
                    -878_000_000,
                    FinalMonitorSeverity::Caution as u8,
                    1
                ),
                (
                    6,
                    420_000_006,
                    -878_000_000,
                    FinalMonitorSeverity::Warning as u8,
                    1
                ),
                (
                    9,
                    419_900_000,
                    -878_100_000,
                    FinalMonitorSeverity::ProtectionLost as u8,
                    1
                ),
            ]
        );
        assert!(RegionalFinalMonitorFrame::not_configured()
            .markers()
            .unwrap()
            .is_empty());
    }

    // Mutation killed: let a checkpoint share or lose a field of the frame.
    // REQ: OA-RWY-030
    #[test]
    fn a_frame_checkpoint_is_an_equal_independent_copy() {
        let mut frame = RegionalFinalMonitorFrame::not_configured();
        frame.status = FinalMonitorStatus::Available;
        frame.alerts.push(alert(3, core::FinalSeverity::Warning));
        frame.timing = timing(1, 2, 3);
        let copy = frame.checkpoint().unwrap();
        assert_eq!(copy, frame);
        frame.alerts.clear();
        assert_eq!(copy.alerts.len(), 1);
    }

    // Mutation killed: reverse the severity tie in the degradation reason or lose either flag.
    // REQ: OA-RWY-016
    #[test]
    fn the_degradation_reason_names_which_core_flags_fired() {
        let result = |input_cadence_degraded, prediction_stale| core::UpdateResult {
            input_cadence_degraded,
            prediction_stale,
            examined: 0,
            alerts: 0,
            degraded: true,
            due: true,
            observed_interval_ns: 0,
            observed_input_interval_ns: 0,
            prediction_age_ns: 0,
        };
        assert_eq!(
            degradation(result(true, true)),
            FinalMonitorDegradation::StalePredictionAndInputCadence
        );
        assert_eq!(
            degradation(result(true, false)),
            FinalMonitorDegradation::InputCadence
        );
        assert_eq!(
            degradation(result(false, true)),
            FinalMonitorDegradation::StalePrediction
        );
        assert_eq!(
            degradation(result(false, false)),
            FinalMonitorDegradation::CoreRefusal
        );
    }

    // Mutation killed: pick another airport's threshold, take the wrong end, or accept two
    // thresholds for one end.
    // REQ: OA-RWY-014, OA-RWY-018
    #[test]
    fn a_threshold_is_found_by_airport_and_end_and_must_be_unique() {
        let model = model_with_thresholds(&[
            ("KORD", "27L", 419_839_003, -878_901_549),
            ("KMDW", "27L", 417_900_000, -877_700_000),
            ("KORD", "27R", 420_028_308, -878_990_833),
        ]);
        let ord = model_threshold(&model, "KORD", *b"27L").unwrap();
        assert_eq!((ord.lat_deg, ord.lon_deg), (41.9839003, -87.8901549));
        let mdw = model_threshold(&model, "KMDW", *b"27L").unwrap();
        assert_eq!((mdw.lat_deg, mdw.lon_deg), (41.79, -87.77));
        assert!(model_threshold(&model, "KORD", *b"09L")
            .unwrap_err()
            .contains("no landing threshold for KORD 09L"));
        let twice = model_with_thresholds(&[
            ("KORD", "27L", 419_839_003, -878_901_549),
            ("KORD", "27L", 419_839_004, -878_901_548),
        ]);
        assert!(model_threshold(&twice, "KORD", *b"27L").is_err());
    }

    // Mutation killed: derive the pair from the wrong ends, or allow more rows than the profile.
    // REQ: OA-RWY-014, OA-RWY-018
    #[test]
    fn configure_derives_each_pair_and_bounds_its_marker_rows() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        assert!(session.is_configured());
        assert_eq!(session.marker_budget(), FINAL_MARKER_ROWS_PER_PAIR);
        assert_eq!(session.pair_ids().len(), 1);
        let id = session.pair_ids()[0];
        assert_eq!((id.first_runway_id, id.second_runway_id), (1, 2));
        assert_eq!((id.first_end_name, id.second_end_name), (*b"27L", *b"27R"));
        // The profile allows fewer rows than the pair asks for.
        let small = FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 5).unwrap();
        assert_eq!(small.marker_budget(), 5);
        // A body with no pair configures nothing and publishes that.
        let none = final_adaptation_parse(b"OAFM-1\nfacility=ZAU\n", "ZAU").unwrap();
        let empty = FinalMonitorSession::configure(&kord_model(), &none, [7; 32], 128).unwrap();
        assert!(!empty.is_configured());
        assert_eq!(empty.marker_budget(), 0);
        assert!(empty.pair_ids().is_empty());
        assert!(empty
            .settings_text()
            .starts_with("FINAL_monitor\tnot configured\n"));
        assert!(FinalMonitorSession::not_configured()
            .settings_text()
            .starts_with("FINAL_monitor\tnot configured\n"));
    }

    // Mutation killed: let the checkpoint of a configured session drop a pair or its state.
    // REQ: OA-RWY-030
    #[test]
    fn a_session_checkpoint_keeps_every_pair_and_the_budget() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let copy = session.checkpoint().unwrap();
        assert_eq!(copy.pair_ids(), session.pair_ids());
        assert_eq!(copy.marker_budget(), session.marker_budget());
        assert_eq!(copy.settings_text(), session.settings_text());
    }

    fn observed(address: u32, lat_e7: i32, lon_e7: i32, newest_source_ns: i64) -> ObservedTrack {
        ObservedTrack {
            state_ns: 0,
            newest_source_ns,
            address,
            lat_e7,
            lon_e7,
            altitude_ft: 1_500,
            vertical_rate_fpm: 0,
            east_mmps: -70_000,
            north_mmps: 0,
            r95_mm: 50_000,
        }
    }

    // Mutation killed: hand over a wrong unit, take a time of exactly zero as invalid or a
    // negative one as valid, or pass an aircraft off the segment or with no address.
    // REQ: OA-RWY-015, OA-RWY-016
    #[test]
    fn the_feed_converts_units_and_refuses_what_cannot_be_predicted() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &session.pairs[0];
        // 3 km out on the 27R final, flying west at 70 m/s, with a 50 m position radius.
        let on_final = |address, newest| observed(address, 420_028_308, -878_628_000, newest);
        let feed = pair.feed(&[on_final(5, 0)], &[]).unwrap();
        assert_eq!(feed.len(), 1);
        let row = &feed[0];
        assert_eq!((row.address, row.newest_source_ns), (5, 0));
        assert_eq!((row.lat_e7, row.lon_e7), (420_028_308, -878_628_000));
        assert!(
            (row.velocity_east_mps + 70.0).abs() < 0.5,
            "{}",
            row.velocity_east_mps
        );
        assert!(row.velocity_north_mps.abs() < 0.5);
        assert_eq!(row.r95_m, 50.0);
        // Rows come back sorted by address, whatever the order they were given in.
        let feed = pair.feed(&[on_final(9, 1), on_final(5, 2)], &[]).unwrap();
        assert_eq!(
            feed.iter().map(|row| row.address).collect::<Vec<_>>(),
            [5, 9]
        );
        // Refusals: no address, a negative time, a repeated address.
        let refused = Err(FinalMonitorDegradation::InvalidPrediction);
        assert_eq!(pair.feed(&[on_final(0, 1)], &[]).map(|_| ()), refused);
        assert_eq!(pair.feed(&[on_final(5, -1)], &[]).map(|_| ()), refused);
        assert_eq!(
            pair.feed(&[on_final(5, 1), on_final(5, 2)], &[])
                .map(|_| ()),
            refused
        );
        // An aircraft beside the segment is not handed over, so it cannot be refused either.
        let beside = observed(6, 420_028_308 + 400_000, -878_628_000, -1);
        assert_eq!(pair.feed(&[beside], &[]).map(|rows| rows.len()), Ok(0));
    }

    // Mutation killed: treat an input of exactly 4.8 s as stale, or one 1 ns older as fresh.
    // REQ: OA-RWY-016
    #[test]
    fn a_prediction_is_stale_only_when_older_than_4_8_seconds() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let now = 100_000_000_000i64;
        let degraded_after = i64::try_from(core::DEGRADED_AFTER_NS).unwrap();
        for (age, stale) in [(degraded_after, false), (degraded_after + 1, true)] {
            let mut session =
                FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
            let track = observed(5, 420_028_308, -878_628_000, now - age);
            let result = session.pairs[0].evaluate(now, &[track], false);
            assert_eq!(result.degraded.len(), usize::from(stale), "age {age}");
            assert_eq!(
                result.status == FinalMonitorStatus::Available,
                !stale,
                "age {age}: {:?}",
                result.status
            );
        }
    }

    /// A track `across_m` from the pair's middle line (positive toward the second course) and
    /// `along_m` along it, flying across the zone, in the pair's own plane.
    fn at_offset(pair: &core::FinalPair, address: u32, across_m: f64, r95_m: f64) -> FeedTrack {
        at_place(pair, address, 0.0, across_m, r95_m)
    }

    /// As [`at_offset`], `along_m` along the course toward the threshold from the middle.
    fn at_place(
        pair: &core::FinalPair,
        address: u32,
        along_m: f64,
        across_m: f64,
        r95_m: f64,
    ) -> FeedTrack {
        let east_m = pair.origin.east_m + pair.axis_east * along_m + pair.normal_east * across_m;
        let north_m =
            pair.origin.north_m + pair.axis_north * along_m + pair.normal_north * across_m;
        FeedTrack {
            address,
            east_m,
            north_m,
            velocity_east_mps: 0.0,
            velocity_north_mps: 0.0,
            r95_m,
            lat_e7: 0,
            lon_e7: 0,
            newest_source_ns: 0,
        }
    }

    /// A tracker row at the middle line of the first KORD pair, `across_m` off it.
    fn row_at(pair: &ConfiguredPair, address: u32, across_m: f64, r95_mm: u32) -> ObservedTrack {
        row_placed(pair, address, 0.0, across_m, r95_mm)
    }

    fn row_placed(
        pair: &ConfiguredPair,
        address: u32,
        along_m: f64,
        across_m: f64,
        r95_mm: u32,
    ) -> ObservedTrack {
        let track = at_place(&pair.pair, address, along_m, across_m, 0.0);
        let geo = oa_runway::plane::to_geo(
            &pair.plane,
            Local {
                east_m: track.east_m,
                north_m: track.north_m,
            },
        )
        .unwrap();
        let mut row = observed(
            address,
            (geo.lat_deg * 1.0e7).round() as i32,
            (geo.lon_deg * 1.0e7).round() as i32,
            100_000_000_000,
        );
        row.east_mmps = 0;
        row.r95_mm = r95_mm;
        row
    }

    // Mutation killed: let one target of unusable uncertainty refuse the whole pair, so another
    // aircraft's warning is lost; or fail to list and count the excluded target.
    // REQ: OA-RWY-030
    #[test]
    fn one_target_of_unusable_uncertainty_does_not_blind_the_monitor_for_the_others() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let mut session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &mut session.pairs[0];
        assert!(pair.pair.max_r95_m < 900.0);
        // Aircraft 5 is inside the zone with a good position; aircraft 9 reports 900 m, above this pair's limit.
        let rows = [
            row_at(pair, 5, 0.0, 20_000),
            row_at(pair, 9, 100.0, 900_000),
        ];
        let result = pair.evaluate(100_000_000_000, &rows, false);
        let alerts: Vec<_> = result
            .alerts
            .iter()
            .map(|a| (a.address, a.severity))
            .collect();
        assert_eq!(alerts, [(5, core::FinalSeverity::Warning)]);
        let listed: Vec<_> = result.degraded.iter().map(|d| d.address).collect();
        assert_eq!(listed, [9]);
        assert_eq!(result.unusable_uncertainty, 1);
        assert_eq!(result.tracks, 2);
        // The excluded aircraft is itself inside the zone: not all clear.
        assert_eq!(
            result.status,
            FinalMonitorStatus::Degraded(FinalMonitorDegradation::UnusableUncertainty)
        );
    }

    // An aircraft whose own report puts it on the ground rests where it landed, inside the corridor:
    // it is no approach and gives no alert, and one whose ground state is not known still does.
    // REQ: OA-CA-079
    #[test]
    fn an_aircraft_reporting_on_the_ground_in_the_zone_is_left_out_and_an_unknown_one_is_not() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let mut session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &mut session.pairs[0];
        for (at, (ground, alerts, tracks, on_ground)) in [
            (oa_ca::GROUND_UNKNOWN, 1, 1, 0),
            (oa_ca::AIRBORNE, 1, 1, 0),
            (oa_ca::ON_GROUND, 0, 0, 1),
        ]
        .into_iter()
        .enumerate()
        {
            let result = pair.evaluate_with_ground(
                100_000_000_000 + at as i64 * 1_000_000_000,
                &[row_at(pair, 5, 0.0, 20_000)],
                &[ground],
                false,
            );
            assert_eq!(result.alerts.len(), alerts, "ground {ground}");
            assert_eq!(result.tracks, tracks, "ground {ground}");
            assert_eq!(result.on_ground, on_ground, "ground {ground}");
        }
        // The one on the ground does not hide the alert of another in the zone.
        let result = pair.evaluate_with_ground(
            103_000_000_000,
            &[row_at(pair, 5, 0.0, 20_000), row_at(pair, 9, 100.0, 20_000)],
            &[oa_ca::GROUND_UNKNOWN, oa_ca::ON_GROUND],
            false,
        );
        let alerts: Vec<_> = result.alerts.iter().map(|a| a.address).collect();
        assert_eq!(alerts, [5]);
        assert_eq!((result.tracks, result.on_ground), (1, 1));
    }

    // Mutation killed: degrade the pair for an excluded target far from the zone, or lose the
    // exclusion count or marker for it.
    // REQ: OA-RWY-030
    #[test]
    fn an_excluded_target_far_from_the_zone_is_marked_and_counted_but_the_pair_stays_available() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let mut session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &mut session.pairs[0];
        let half = pair.pair.ntz_half_width_m;
        let far = half + 900.0 + 1.5 + 50.0;
        let rows = [row_at(pair, 5, 0.0, 20_000), row_at(pair, 9, far, 900_000)];
        let result = pair.evaluate(100_000_000_000, &rows, false);
        assert_eq!(result.alerts.len(), 1);
        assert_eq!(result.status, FinalMonitorStatus::Available);
        assert_eq!(result.degraded.len(), 1);
        assert_eq!(result.degraded[0].address, 9);
        assert_eq!(result.unusable_uncertainty, 1);
        // With no other aircraft the excluded one alone cannot give an alert either.
        let alone = pair.evaluate(101_000_000_000, &[row_at(pair, 9, far, 900_000)], false);
        assert!(alone.alerts.is_empty());
        assert_eq!(alone.degraded.len(), 1);
    }

    /// One aircraft in the zone 100 m from the threshold, and `fillers` still ones beside the zone,
    /// the first 200 m from the threshold and each next 20 m farther out. Filler addresses fall
    /// as they go out, so the order by address is the reverse of the order by distance.
    fn flood(pair: &ConfiguredPair, fillers: u32) -> Vec<ObservedTrack> {
        let half = pair.pair.course_length_m * 0.5;
        let mut rows = vec![row_placed(pair, 5, half - 100.0, 0.0, 20_000)];
        for k in 0..fillers {
            let along = half - 200.0 - 20.0 * f64::from(k);
            rows.push(row_placed(pair, 2_000 - k, along, -700.0, 20_000));
        }
        rows
    }

    // Mutation killed: refuse the whole pair for more rows than the core takes, move the limit
    // by one, or keep the rows by address instead of by distance from the threshold.
    // REQ: OA-RWY-030
    #[test]
    fn rows_above_the_core_capacity_are_left_out_farthest_first_and_never_blind_the_pair() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        for (rows, left_out) in [(255u32, 0u16), (256, 0), (257, 1), (300, 44)] {
            let mut session =
                FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
            let pair = &mut session.pairs[0];
            let result = pair.evaluate(100_000_000_000, &flood(pair, rows - 1), false);
            let case = format!("{rows} rows");
            let alerts: Vec<_> = result
                .alerts
                .iter()
                .map(|a| (a.address, a.severity))
                .collect();
            assert_eq!(alerts, [(5, core::FinalSeverity::Warning)], "{case}");
            assert_eq!(result.tracks, u16::try_from(rows).unwrap(), "{case}");
            assert_eq!(result.over_capacity, left_out, "{case}");
            assert_eq!(result.unusable_uncertainty, 0, "{case}");
            assert_eq!(result.degraded.len(), usize::from(left_out), "{case}");
            let expected = if left_out == 0 {
                FinalMonitorStatus::Available
            } else {
                FinalMonitorStatus::Degraded(FinalMonitorDegradation::OverCapacity)
            };
            assert_eq!(result.status, expected, "{case}");
            // Fillers k = 0..255 are kept; the ones left out are the farthest, k = 255 onward.
            let mut listed: Vec<_> = result.degraded.iter().map(|d| d.address).collect();
            listed.sort_unstable();
            let want: Vec<u32> = (0..u32::from(left_out))
                .rev()
                .map(|i| 2_000 - 255 - i)
                .collect();
            assert_eq!(listed, want, "{case}");
        }
    }

    // Mutation killed: count the distance from the middle of the course instead of the threshold,
    // from the outer fix, or either side of the threshold alike.
    // REQ: OA-RWY-030
    #[test]
    fn rows_left_out_are_the_farthest_from_the_threshold_along_the_course() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &session.pairs[0].pair;
        // Address 2 is farthest out; address 1 is 1 km out, nearer the middle than address 2 is,
        // and address 3 is 1 km out on the other side of the middle but nearer the threshold.
        let mut rows = vec![
            at_place(pair, 2, -3_000.0, 0.0, 10.0),
            at_place(pair, 1, -1_000.0, 0.0, 10.0),
            at_place(pair, 3, 1_000.0, 0.0, 10.0),
        ];
        rows.extend((0..254).map(|k| at_place(pair, 100 + k, 2_000.0 + f64::from(k), 700.0, 10.0)));
        let (kept, over) = split_over_capacity(pair, rows);
        assert_eq!(kept.len(), core::MAX_TRACKS);
        assert!(kept.windows(2).all(|w| w[0].address < w[1].address));
        assert_eq!(over.iter().map(|t| t.address).collect::<Vec<_>>(), [2]);
        // Under the cap nothing is reordered or left out.
        let few = vec![
            at_place(pair, 9, 0.0, 0.0, 10.0),
            at_place(pair, 4, 1.0, 0.0, 10.0),
        ];
        let (kept, over) = split_over_capacity(pair, few);
        assert_eq!(kept.iter().map(|t| t.address).collect::<Vec<_>>(), [9, 4]);
        assert!(over.is_empty());
    }

    // Mutation killed: count a stale aircraft as excluded for uncertainty too, give the stale
    // reason up for the uncertainty one, or count only one of several excluded aircraft.
    // REQ: OA-RWY-030
    #[test]
    fn stale_and_uncertain_aircraft_are_each_listed_once_and_counted_by_their_own_reason() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let mut session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = &mut session.pairs[0];
        let now = 100_000_000_000;
        let mut stale_and_uncertain = row_at(pair, 7, 0.0, 900_000);
        stale_and_uncertain.newest_source_ns = now - 5_000_000_000;
        let rows = [
            row_at(pair, 5, 0.0, 20_000),
            stale_and_uncertain,
            row_at(pair, 8, 50.0, 900_000),
            row_at(pair, 9, -50.0, 900_000),
        ];
        let result = pair.evaluate(now, &rows, false);
        assert_eq!(
            result.status,
            FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction)
        );
        assert_eq!(result.unusable_uncertainty, 2);
        assert_eq!(result.stale, 1);
        assert_eq!(result.over_capacity, 0);
        assert_eq!(result.tracks, 4);
        let mut listed: Vec<_> = result.degraded.iter().map(|d| d.address).collect();
        listed.sort_unstable();
        assert_eq!(listed, [7, 8, 9]);
        assert_eq!(result.alerts.len(), 1);
    }

    // Mutation killed: sum a reason from the wrong pair field, or drop a pair from the sum.
    // REQ: OA-RWY-030
    #[test]
    fn the_frame_sums_the_aircraft_not_monitored_by_reason_over_its_pairs() {
        let pair = |stale, unusable_uncertainty, over_capacity| RegionalFinalMonitorPair {
            id: pair_id(),
            status: FinalMonitorStatus::Available,
            tracks: 0,
            on_ground: 0,
            unusable_uncertainty,
            stale,
            over_capacity,
        };
        let mut frame = RegionalFinalMonitorFrame::not_configured();
        assert!(frame.not_monitored() == Default::default());
        frame.pairs = vec![pair(1, 2, 3), pair(10, 20, 30)];
        let counts = frame.not_monitored();
        assert_eq!(
            (counts.stale, counts.uncertain, counts.capacity),
            (11, 22, 33)
        );
    }

    // Mutation killed: shift the uncertainty limit by one step either way, or compare with a
    // wrong operator.
    // REQ: OA-RWY-016
    #[test]
    fn the_uncertainty_limit_is_exact() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = session.pairs[0].pair;
        let limit = pair.max_r95_m;
        assert!(!uncertainty_unusable(&pair, limit));
        assert!(!uncertainty_unusable(&pair, limit - 0.001));
        assert!(uncertainty_unusable(
            &pair,
            f64::from_bits(limit.to_bits() + 1)
        ));
        assert!(uncertainty_unusable(&pair, limit + 0.001));
        // Through the whole pair: a millimetre either side of the limit in the tracker's unit.
        let mut session = session;
        let below = (limit * 1000.0).floor() as u32;
        let pair = &mut session.pairs[0];
        let ok = pair.evaluate(100_000_000_000, &[row_at(pair, 5, 0.0, below)], false);
        assert_eq!((ok.unusable_uncertainty, ok.alerts.len()), (0, 1));
        let over = pair.evaluate(101_000_000_000, &[row_at(pair, 5, 0.0, below + 1)], false);
        assert_eq!((over.unusable_uncertainty, over.alerts.len()), (1, 0));
    }

    // Mutation killed: move the near-zone limit, ignore the uncertainty or the margin, or test
    // one side of the middle line only.
    // REQ: OA-RWY-030
    #[test]
    fn an_excluded_target_is_near_the_zone_out_to_its_uncertainty_envelope() {
        let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
        let session =
            FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap();
        let pair = session.pairs[0].pair;
        let edge = pair.ntz_half_width_m + 400.0 + 1.5;
        for side in [1.0, -1.0] {
            assert!(near_ntz(
                &pair,
                &at_offset(&pair, 9, side * (edge - 0.01), 400.0)
            ));
            assert!(!near_ntz(
                &pair,
                &at_offset(&pair, 9, side * (edge + 0.01), 400.0)
            ));
        }
        // A larger uncertainty widens it; a smaller one narrows it.
        assert!(near_ntz(&pair, &at_offset(&pair, 9, edge + 50.0, 460.0)));
        assert!(!near_ntz(
            &pair,
            &at_offset(&pair, 9, edge - 50.0 + 1.0, 340.0)
        ));
    }

    // Mutation killed: list an aircraft that already alerts, or list one aircraft twice.
    // REQ: OA-RWY-016, OA-RWY-017
    #[test]
    fn a_degraded_aircraft_is_listed_once_and_never_beside_its_own_alert() {
        let degraded = |address| RegionalFinalMonitorDegradedTrack {
            address,
            pair_id: pair_id(),
            lat_e7: 0,
            lon_e7: 0,
        };
        let alerts = [alert(7, core::FinalSeverity::Warning)];
        let mut listed = vec![degraded(4)];
        list_degraded(
            &alerts,
            &mut listed,
            vec![degraded(7), degraded(9), degraded(9), degraded(4)],
        );
        let addresses: Vec<u32> = listed.iter().map(|track| track.address).collect();
        assert_eq!(addresses, [4, 9]);
    }
}
