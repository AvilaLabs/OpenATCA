//! The fill monitor on a real surveillance session (OA-REG-083): the track table's fill and
//! refusals as the tracker holds them, and the warning and full lines they raise.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::fill_monitor::{FillMonitor, FillSample, FillState, Table, TABLE_COUNT};
use oa_regional_session::input::PositionAccuracy;
use oa_regional_session::surveillance::{
    surveillance_begin, surveillance_event, surveillance_fill, surveillance_finish,
    surveillance_new, SurveillanceConfig, MAX_TRACKS,
};
use oa_regional_session::{EventKind, Identity, NormalizedEvent, SourceKind};

fn position(receipt_ns: i64, sequence: u64, address: u32) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns,
        input_receipt_ns: receipt_ns,
        source_ns: receipt_ns,
        sequence,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: u128::from(address),
            aircraft_address: address,
        },
        centre: *b"TEST",
        kind: EventKind::Position {
            latitude_e7: 410_000_000 + i32::try_from(address).unwrap() * 100_000,
            longitude_e7: -870_000_000,
            altitude_ft: Some(20_000),
            east_mmps: 10_000,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

/// A session that has been fed one report from each of `count` aircraft in one frame.
fn session_with(count: u32) -> oa_regional_session::surveillance::Surveillance {
    let mut session = surveillance_new(
        synthetic_model().expect("synthetic model"),
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
    )
    .expect("session");
    surveillance_begin(&mut session, 1_000_000_000).expect("begin");
    for address in 1..=count {
        let event = position(1_000_000_000, u64::from(address), address);
        surveillance_event(&mut session, &event).expect("event");
    }
    surveillance_finish(&mut session, None).expect("finish");
    session
}

fn tracks(session: &oa_regional_session::surveillance::Surveillance) -> FillSample {
    let mut samples = [FillSample::default(); TABLE_COUNT];
    surveillance_fill(session, &mut samples);
    samples[Table::Tracks as usize]
}

// REQ: OA-REG-083
#[test]
fn the_track_table_reports_what_the_tracker_holds_and_warns_at_eighty_percent() {
    assert_eq!(MAX_TRACKS, 32);
    let below = tracks(&session_with(25));
    assert_eq!((below.used, below.capacity, below.refused), (25, 32, 0));
    let mut monitor = FillMonitor::default();
    assert_eq!(
        monitor.observe(Table::Tracks, below),
        None,
        "25 of 32 is 78.1 %"
    );

    let at = tracks(&session_with(26));
    assert_eq!(at.used, 26, "26 of 32 is 81.3 %");
    let change = monitor.observe(Table::Tracks, at).expect("warns");
    assert_eq!(change.state, FillState::Warning);
    assert_eq!(
        change.line(),
        "fill WARNING: track table 26/32 (81%) refused=0"
    );
}

// REQ: OA-REG-083
#[test]
fn a_full_track_table_is_full_and_the_refused_entries_are_counted() {
    let full = tracks(&session_with(32));
    assert_eq!((full.used, full.capacity, full.refused), (32, 32, 0));
    let mut monitor = FillMonitor::default();
    let change = monitor.observe(Table::Tracks, full).expect("full");
    assert_eq!(change.state, FillState::Full);

    let over = tracks(&session_with(35));
    assert_eq!(over.used, 32);
    assert_eq!(over.refused, 3, "three reports found no free slot");
    assert_eq!(monitor.observe(Table::Tracks, over), None, "still full");
    assert_eq!(monitor.counts().fulls, 1);
}

// REQ: OA-REG-083
#[test]
fn tables_a_session_does_not_have_report_nothing() {
    let mut samples = [FillSample::default(); TABLE_COUNT];
    surveillance_fill(&session_with(1), &mut samples);
    assert_eq!(
        samples[Table::MsawOpenAlerts as usize],
        FillSample::default()
    );
    assert_eq!(samples[Table::Flights as usize], FillSample::default());
}
