//! The multilateration (WAM) input of the session (OA-TRK-470, OA-TRK-471, OA-TRK-474,
//! OA-TRK-475). Shell (B1, B3, B7).
//!
//! **Not wired.** No recorded or live input of a run reads CAT020 or CAT019: only tests call
//! [`WamInput`].
//!
//! CAT020 target reports and CAT019 system status messages are read by the one decoder of the
//! source (`oa_track::wam`), which admits each report as a `Measurement` of the multilateration
//! sensor or refuses it under one named reason, counted per sensor, and keeps the feed state of
//! each system from its status messages. This module turns each admitted report into a position
//! event of the multilateration kind, the form every other position report takes into the
//! session, so the tracker, the share of the session's events, the counts and the input log all
//! treat it as they treat a report of any other kind.
//!
//! A report carries no velocity: the event states none (`has_velocity` is false). Its altitude is
//! the flight level of I020/090 when that is valid and not garbled; a geometric height has no
//! place in a position event (which carries a barometric altitude) and is dropped here, as the
//! tracker would otherwise read a WGS-84 height as a pressure altitude.

use oa_track::cat048::SessionWindow;
use oa_track::source_contract::{ReportKind, SourceCounts, SourceFeed};
use oa_track::wam::{
    wam_to_measurements_counted, WamBlockCounts, WamFeeds, WamSystems, WamWarnings,
    WAM_REFUSAL_NAMES,
};
use oa_track::{Measurement, M_ALT_GEOMETRIC, NONE_I32, NO_IDENT};

use crate::input::{EventKind, Identity, NormalizedEvent, PositionAccuracy, SourceKind};

/// The multilateration input: the systems it knows, its counts and the feed states of its systems.
/// A7.2: cold struct (one per session).
#[derive(Debug, Clone)]
pub struct WamInput {
    systems: WamSystems,
    centre: [u8; 4],
    counts: SourceCounts,
    feeds: WamFeeds,
    next_sequence: u64,
}

impl WamInput {
    /// An input of `systems`, its events naming the centre `centre`, numbered from `first_sequence`.
    pub fn new(systems: WamSystems, centre: [u8; 4], first_sequence: u64) -> Self {
        WamInput {
            systems,
            centre,
            counts: SourceCounts::new(WAM_REFUSAL_NAMES),
            feeds: WamFeeds::new(),
            next_sequence: first_sequence,
        }
    }

    /// Reads the CAT020 and CAT019 blocks in `bytes`, received at `receipt_ns`, and returns the
    /// position events of the reports admitted, in the order of the bytes, with what the call did.
    pub fn offer(
        &mut self,
        bytes: &[u8],
        receipt_ns: i64,
        window: &SessionWindow,
    ) -> (Vec<NormalizedEvent>, WamBlockCounts) {
        let mut out = Vec::new();
        let c = wam_to_measurements_counted(
            bytes,
            &self.systems,
            receipt_ns,
            window,
            &mut out,
            &mut self.counts,
            &mut self.feeds,
        );
        let mut events = Vec::with_capacity(out.len());
        for m in &out {
            events.push(self.event_of(m, receipt_ns));
        }
        (events, c)
    }

    fn event_of(&mut self, m: &Measurement, receipt_ns: i64) -> NormalizedEvent {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        NormalizedEvent {
            input_receipt_ns: receipt_ns,
            receipt_ns,
            source_ns: m.toa_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: m.addr,
            },
            centre: self.centre,
            kind: EventKind::Position {
                latitude_e7: m.lat_e7,
                longitude_e7: m.lon_e7,
                altitude_ft: (m.alt_ft != NONE_I32 && m.flags & M_ALT_GEOMETRIC == 0)
                    .then_some(m.alt_ft),
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign: None,
                accuracy: accuracy_of(m),
                squawk: (m.ident != NO_IDENT).then_some(m.ident),
            },
        }
    }

    /// The counts of the input, per sensor (`oa_track::wam::WAM_SENSOR`, or `NO_SENSOR` for a
    /// system not in the table).
    pub fn counts(&self) -> &SourceCounts {
        &self.counts
    }

    /// The I020/030 warnings system `sac`/`sic` has reported.
    pub fn warnings(&self, sac: u8, sic: u8) -> WamWarnings {
        self.feeds.warnings(sac, sic)
    }

    /// The feed state of the multilateration sensor at `now_ns`.
    pub fn feed(&self, now_ns: i64) -> SourceFeed {
        self.feeds.state(&self.systems, now_ns)
    }
}

/// The accuracy a position event of the measurement states: the larger axis sigma of its
/// covariance, in millimetres, bounded to what an accuracy may state; the multilateration kind,
/// flagged low quality as every report that is not direct ADS-B is.
fn accuracy_of(m: &Measurement) -> PositionAccuracy {
    let var = m
        .pos_cov_m2
        .first()
        .copied()
        .unwrap_or(0.0)
        .max(m.pos_cov_m2.get(2).copied().unwrap_or(0.0));
    let mm = (f64::from(var).sqrt() * 1000.0).round();
    let mm = if mm.is_finite() { mm } else { 0.0 };
    PositionAccuracy {
        pos_sigma_mm: (mm as u32).clamp(
            PositionAccuracy::MIN_POS_SIGMA_MM,
            PositionAccuracy::MAX_POS_SIGMA_MM,
        ),
        vel_sigma_mmps: 0,
        vel_lag_ms: 0,
        has_velocity: false,
        low_quality: true,
        kind: ReportKind::Wam,
    }
}
