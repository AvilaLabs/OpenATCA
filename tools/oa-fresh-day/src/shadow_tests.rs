//! Tests of the shadow comparison (`shadow.rs`).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::feeds::text_key;
use crate::own_path::Judged;

/// [`Tracks`] over the whole of a run at once.
fn compare_tracks(
    label: (&'static str, &'static str),
    split: bool,
    records: &mut [Track],
    frames: impl IntoIterator<Item = (i64, Vec<(u32, Own)>)>,
    adsb: &AdsbTimes,
    flags: &RefFlags,
    report: &mut Report,
) {
    let mut tracks = Tracks::new(label, split);
    tracks.add(records, frames, adsb, flags);
    tracks.finish(report);
}

fn rec(t_s: i64, lat: i32, lon: i32, addr: Option<u32>, adsb: bool) -> Track {
    Track {
        time_ms: t_s * 1000,
        lat_e7: lat,
        lon_e7: lon,
        alt_ft: Some(35_000),
        vx_e2: Some(40_000),
        vy_e2: Some(0),
        vvert: None,
        addr,
        track_num: Some(1),
        beacon: None,
        adsb: Some(adsb),
        src: *b"JAX\0",
    }
}

fn own(t_s: i64, lat: i32, lon: i32) -> Own {
    Own {
        time_ns: t_s * 1_000_000_000,
        lat_e7: lat,
        lon_e7: lon,
        alt_ft: 35_000,
        east_mmps: (400.0 * 514.444) as i32,
        north_mmps: 0,
    }
}

fn frames(addrs: &[u32]) -> Vec<(i64, Vec<(u32, Own)>)> {
    (0..10)
        .map(|s| {
            (
                s * 1_000_000_000,
                addrs
                    .iter()
                    .map(|a| (*a, own(s, 300_000_000, -800_000_000 + (s as i32) * 1000)))
                    .collect(),
            )
        })
        .collect()
}

fn adsb_with(addr: u32, seconds: &[i64]) -> AdsbTimes {
    let mut a = AdsbTimes::default();
    a.all
        .insert(addr, seconds.iter().map(|s| s * 1000).collect());
    a.any_s = seconds.to_vec();
    a
}

// Derivation: a reference record flying north at the speed we have flying east is gross by its
// angle alone. Where the aircraft's own ADS-B track is east it is the reference that is off
// (the class), and where it is north it is ours that is off (unexplained), both counted.
// REQ: OA-MEAS-007
#[test]
fn the_aircrafts_own_track_settles_an_angle_only_difference() {
    for (own_track_ddeg, class, ours, reference) in [
        (900, Class::ReferenceTrackOff, 1, 0),
        (0, Class::Unexplained, 0, 1),
    ] {
        let mut north = rec(3, 300_000_000, -800_003_000, Some(9), false);
        north.vx_e2 = Some(0);
        north.vy_e2 = Some(40_000);
        let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
        adsb.trk.insert(9, vec![(3_000, own_track_ddeg)]);
        let mut report = Report::default();
        compare_tracks(
            ("independent", "dependent"),
            true,
            &mut [north],
            frames(&[9]),
            &adsb,
            &RefFlags::default(),
            &mut report,
        );
        let ind = &report.figures[0];
        assert_eq!((ind.compared, ind.agree), (1, 0));
        assert_eq!(ind.classes.get(&class), Some(&1), "{class:?}");
        let line = |text: &str| {
            ind.other
                .iter()
                .rev()
                .find(|(name, _)| name.trim() == text)
                .map(|(_, n)| *n)
        };
        assert_eq!(line("arbiter closer to ours"), Some(ours));
        assert_eq!(line("arbiter closer to the reference"), Some(reference));
    }
}

// REQ: OA-MEAS-007
#[test]
fn a_class_is_named_and_the_list_ends_in_unexplained() {
    assert_eq!(Class::Unexplained.name(), "unexplained");
    assert!(Class::Ground < Class::Unexplained);
    assert!(Class::NoAdsb.name().starts_with("no ADS-B"));
}

// REQ: OA-MEAS-009
#[test]
fn near_finds_a_time_inside_the_margin_and_not_one_a_millisecond_outside() {
    let v = vec![1_000, 5_000, 30_000];
    assert!(!near(Some(&v), 15_000, 9_999));
    assert!(near(Some(&v), 15_000, 10_000));
    assert!(near(Some(&v), 40_000, 10_000));
    assert!(!near(Some(&v), 40_001, 10_000));
    assert!(!near(None, 0, 1_000_000));
}

// REQ: OA-MEAS-009
#[test]
fn a_hole_in_the_clip_is_a_gap_only_over_twenty_seconds_and_only_between_reports() {
    let any = vec![100, 101, 102, 130, 131];
    assert!(in_input_gap(&any, 115_000));
    assert!(!in_input_gap(&any, 101_500));
    // Exactly 2 x 10 s between two reports is not a gap; one second more is.
    assert!(!in_input_gap(&[100, 120], 110_000));
    assert!(in_input_gap(&[100, 121], 110_000));
    // Before the first report and after the last the clip says nothing.
    assert!(!in_input_gap(&any, 50_000));
    assert!(!in_input_gap(&any, 200_000));
}

// REQ: OA-MEAS-007
#[test]
fn a_record_of_an_address_we_never_tracked_is_explained_only_when_the_input_was_missing() {
    // The record names address 7 at second 4 and we hold no track of 7.
    let mut records = vec![
        rec(4, 300_000_000, -800_004_000, Some(7), false),
        rec(5, 300_000_000, -800_005_000, Some(8), false),
    ];
    let mut adsb = adsb_with(8, &[3, 4, 5, 6]);
    adsb.all.insert(7, vec![100_000]);
    let mut report = Report::default();
    compare_tracks(
        ("independent", "dependent"),
        true,
        &mut records,
        frames(&[9]),
        &adsb,
        &RefFlags::default(),
        &mut report,
    );
    let ind = &report.figures[0];
    assert_eq!(ind.compared, 2);
    // 7 had no report near second 4 (no ADS-B); 8 had them and we hold no track: unexplained.
    assert_eq!(ind.classes.get(&Class::NoAdsb), Some(&1));
    assert_eq!(ind.classes.get(&Class::Unexplained), Some(&1));
    assert_eq!(ind.agree, 0);
}

// REQ: OA-MEAS-007
#[test]
fn a_matched_pair_agrees_inside_the_thresholds_and_a_gross_one_is_listed_with_its_class() {
    let mut records = vec![
        // On our line.
        rec(3, 300_000_000, -800_003_000, Some(9), false),
        // 1.2 NM north of it: gross.
        rec(4, 300_200_000, -800_004_000, Some(9), false),
        // The same gross position, but flagged ADS-B: the dependent figure.
        rec(5, 300_200_000, -800_005_000, Some(9), true),
    ];
    let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
    adsb.ground.insert(9, vec![4_000]);
    let mut report = Report::default();
    compare_tracks(
        ("independent", "dependent"),
        true,
        &mut records,
        frames(&[9]),
        &adsb,
        &RefFlags::default(),
        &mut report,
    );
    let (ind, dep) = (&report.figures[0], &report.figures[1]);
    assert_eq!((ind.compared, ind.agree), (2, 1));
    assert_eq!(ind.classes.get(&Class::Ground), Some(&1));
    assert_eq!((dep.compared, dep.agree), (1, 0));
    // The ground report at second 4 is within 10 s of the dependent record at second 5 too.
    assert_eq!(dep.classes.get(&Class::Ground), Some(&1));
    assert_eq!(report.differences.len(), 2);
    assert_eq!(ind.rate(), Some(0.5));
}

// REQ: OA-MEAS-007
#[test]
fn a_gross_difference_of_a_coasting_reference_track_is_that_class_before_any_other() {
    let mut r = rec(4, 300_200_000, -800_004_000, Some(9), false);
    r.track_num = Some(42);
    let mut flags = RefFlags::default();
    flags.coasting.insert((4_000, *b"JAX\0", 42));
    let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
    adsb.ground.insert(9, vec![4_000]);
    let mut report = Report::default();
    compare_tracks(
        ("independent", "dependent"),
        true,
        &mut [r],
        frames(&[9]),
        &adsb,
        &flags,
        &mut report,
    );
    assert_eq!(report.figures[0].classes.get(&Class::Coasting), Some(&1));
    assert_eq!(report.figures[0].classes.get(&Class::Ground), None);
}

// REQ: OA-MEAS-007
#[test]
fn a_track_in_a_covered_cell_but_an_altitude_band_with_no_records_is_outside_cover() {
    let mut low: Vec<Track> = (0..200)
        .map(|i| rec(i, 300_000_000, -800_000_000, Some(99), false))
        .collect();
    for r in &mut low {
        r.alt_ft = Some(12_000);
    }
    let cover = Cover::from_records(&low);
    let sample = |alt_ft| Sample {
        time_ms: 150_000,
        addr: 7,
        lat_e7: 300_000_000,
        lon_e7: -800_000_000,
        alt_ft,
    };
    let mut report = Report::default();
    ours_in_reference(
        &[sample(30_000), sample(11_000)],
        &[],
        &AdsbTimes::default(),
        &cover,
        &mut report,
    );
    let f = &report.figures[0];
    assert_eq!(f.classes.get(&Class::OutsideCover), Some(&1));
    assert_eq!(f.unexplained(), 1);
}

// REQ: OA-MEAS-007
#[test]
fn a_gross_difference_of_a_record_with_zero_velocity_and_zero_altitude_is_no_measure() {
    let mut r = rec(4, 300_000_000, -800_000_000, Some(9), false);
    r.vx_e2 = Some(0);
    r.vy_e2 = Some(0);
    r.alt_ft = Some(0);
    let mut flags = RefFlags::default();
    flags.placeholder.insert((4_000, *b"JAX\0", 1));
    let mut report = Report::default();
    compare_tracks(
        ("independent", "dependent"),
        true,
        &mut [r],
        frames(&[9]),
        &adsb_with(9, &[2, 3, 4, 5, 6]),
        &flags,
        &mut report,
    );
    assert_eq!(report.figures[0].classes.get(&Class::NoMeasure), Some(&1));
    assert_eq!(report.figures[0].unexplained(), 0);
}

// REQ: OA-MEAS-007
#[test]
fn the_report_of_another_centre_judges_our_record_by_that_centres_copy() {
    let mut zau = eram(10_000, 5);
    zau.centre = *b"ZAU\0";
    zau.status = oa_fixm::STATUS_DROPPED;
    let mut report = Report {
        centre: Centre::named("ZAU").unwrap_or_default(),
        ..Report::default()
    };
    compare_flight_data(&[zau], &Table::new(vec![]), &mut report);
    let held = &report.figures[0];
    assert_eq!(held.output, report.centre.held_output);
    assert_eq!(held.compared, 1);
    // Jacksonville's report holds the message to be another centre's.
    let mut report = Report::default();
    compare_flight_data(&[zau], &Table::new(vec![]), &mut report);
    assert_eq!(report.figures[0].compared, 0);
}

// REQ: OA-MEAS-008
#[test]
fn a_reference_with_no_independence_flag_gives_one_consistency_figure() {
    let mut r = rec(3, 300_000_000, -800_003_000, Some(9), false);
    r.adsb = None;
    let mut report = Report::default();
    compare_tracks(
        ("independent", "consistency"),
        false,
        &mut [r],
        frames(&[9]),
        &adsb_with(9, &[3]),
        &RefFlags::default(),
        &mut report,
    );
    assert_eq!(report.figures.len(), 1);
    assert_eq!(report.figures[0].basis, Basis::Consistency);
    assert_eq!(report.figures[0].agree, 1);
}

// REQ: OA-MEAS-007
#[test]
fn our_track_is_found_by_address_or_by_gate_and_a_loss_is_classed_by_cover_and_code() {
    let samples = vec![
        Sample {
            time_ms: 60_000,
            addr: 1,
            lat_e7: 300_000_000,
            lon_e7: -800_000_000,
            alt_ft: 0,
        },
        Sample {
            time_ms: 60_000,
            addr: 2,
            lat_e7: 300_000_000,
            lon_e7: -800_000_000,
            alt_ft: 0,
        },
        Sample {
            time_ms: 60_000,
            addr: 3,
            lat_e7: 310_000_000,
            lon_e7: -810_000_000,
            alt_ft: 0,
        },
        Sample {
            time_ms: 60_000,
            addr: 4,
            lat_e7: 100_000_000,
            lon_e7: -500_000_000,
            alt_ft: 0,
        },
    ];
    // Address 1 has a record 20 s away; a record with no address lies within the gate of 2's
    // position at 55 s; 3 squawks 1200; 4 is over a cell with no records.
    let reference = vec![
        rec(80, 301_000_000, -801_000_000, Some(1), false),
        rec(55, 300_050_000, -800_000_000, None, false),
    ];
    let mut adsb = AdsbTimes::default();
    adsb.vfr.insert(3, vec![60_000]);
    let mut cover_records: Vec<Track> = (0..150)
        .map(|i| rec(i, 300_000_000, -800_000_000, Some(99), false))
        .collect();
    cover_records.extend(reference.iter().copied());
    let cover = Cover::from_records(&cover_records);
    let mut report = Report::default();
    ours_in_reference(&samples, &reference, &adsb, &cover, &mut report);
    let f = &report.figures[0];
    assert_eq!((f.compared, f.agree), (4, 2));
    assert_eq!(f.classes.get(&Class::VfrCode), Some(&1));
    assert_eq!(f.classes.get(&Class::OutsideCover), Some(&1));
    assert_eq!(f.unexplained(), 0);
}

fn ours_line(t_ms: i64, gufi: u128, alt: i32, owner: &str, ho: u8) -> Ours {
    Ours {
        time_ms: t_ms,
        gufi,
        addr: Some(0xabc001),
        centre: "ZJX".into(),
        callsign: "TST1".into(),
        plan_state: 2,
        assigned_form: oa_flight::ALT_SIMPLE,
        assigned_a: alt,
        assigned_b: 0,
        interim_form: 0,
        interim_a: 0,
        owner: owner.into(),
        handoff_state: ho,
        handoff_from: "-".into(),
        handoff_to: "-".into(),
        handoff_accepted: "-".into(),
        doubt: 0,
    }
}

fn unit8(unit: &[u8; 3], sector: &[u8; 2]) -> [u8; 8] {
    [unit[0], unit[1], unit[2], 0, sector[0], sector[1], 0, 0]
}

fn eram(recv_ms: i64, gufi: u128) -> Eram {
    Eram {
        recv_ms,
        ts_ms: recv_ms,
        gufi,
        centre: crate::centre::ZJX.feed_code(),
        callsign: *b"TST1\0\0\0\0",
        address: None,
        adsb_address: None,
        status: 0,
        assigned_form: 0,
        assigned_ft: 0,
        assigned_hi_ft: 0,
        controlling: None,
        handoff_event: 0,
        receiving: None,
        transferring: None,
        accepting: None,
        position: None,
        velocity_dkt: None,
    }
}

// REQ: OA-MEAS-008
#[test]
fn an_assigned_altitude_is_read_from_our_table_five_seconds_after_the_message() {
    let table = Table::new(vec![
        ours_line(1_000, 1, 33_000, "ZJX/12", 0),
        ours_line(104_000, 1, 35_000, "ZJX/12", 0),
    ]);
    let mut a = eram(100_000, 1);
    a.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
    a.assigned_ft = 35_000;
    // Read at 105 s: our record held 35,000 from 104 s: agree.
    let mut b = eram(200_000, 1);
    b.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
    b.assigned_ft = 37_000;
    // The record still holds 35,000 at 205 s: a difference nothing explains.
    let mut report = Report::default();
    compare_flight_data(&[a, b], &table, &mut report);
    let f = &report.figures[1];
    assert_eq!((f.compared, f.agree, f.unexplained()), (2, 1, 1));
    assert_eq!(report.differences.len(), 1);
    assert!(report.differences[0].detail.contains("37000"));
}

// REQ: OA-MEAS-009
#[test]
fn a_message_followed_by_another_inside_the_lag_and_one_older_than_a_received_one_are_not_samples()
{
    let table = Table::new(vec![ours_line(1_000, 1, 35_000, "ZJX/12", 0)]);
    let mut a = eram(100_000, 1);
    a.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
    a.assigned_ft = 31_000;
    let mut b = eram(102_000, 1);
    b.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
    b.assigned_ft = 35_000;
    // Older by its own time than `b`, received after it.
    let mut c = eram(200_000, 1);
    c.ts_ms = 90_000;
    c.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
    c.assigned_ft = 29_000;
    let mut report = Report::default();
    compare_flight_data(&[a, b, c], &table, &mut report);
    let f = &report.figures[1];
    // `a` is superseded; `b` agrees; `c` is out of order.
    assert_eq!((f.compared, f.agree), (2, 1));
    assert_eq!(f.classes.get(&Class::OutOfOrder), Some(&1));
    assert_eq!(f.other.first().map(|o| o.1), Some(1));
}

// REQ: OA-MEAS-007
#[test]
fn another_centres_flight_is_counted_apart_and_a_zjx_flight_the_session_lacks_is_a_difference() {
    let table = Table::new(Vec::new());
    let mut a = eram(100_000, 1);
    a.centre = *b"ZTL\0";
    a.controlling = Some(unit8(b"ZTL", b"12"));
    let mut b = eram(100_000, 2);
    b.controlling = Some(unit8(b"ZJX", b"12"));
    let mut report = Report::default();
    compare_flight_data(&[a, b], &table, &mut report);
    let held = &report.figures[0];
    assert_eq!((held.compared, held.agree, held.unexplained()), (1, 0, 1));
    let owner = &report.figures[2];
    assert_eq!(
        owner
            .other
            .iter()
            .find(|o| o.0.starts_with("messages of another"))
            .map(|o| o.1),
        Some(1)
    );
    assert_eq!((owner.compared, owner.unexplained()), (1, 1));
}

// REQ: OA-MEAS-008
#[test]
fn a_handoff_event_leaves_our_record_in_the_state_the_event_names() {
    let mut init = eram(100_000, 1);
    init.handoff_event = oa_fixm::HANDOFF_INITIATION;
    init.transferring = Some(unit8(b"ZJX", b"12"));
    init.receiving = Some(unit8(b"ZTL", b"34"));
    let mut acc = eram(200_000, 1);
    acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
    acc.accepting = Some(unit8(b"ZTL", b"34"));
    let mut offered = ours_line(101_000, 1, 0, "ZJX/12", 1);
    offered.handoff_from = "ZJX/12".into();
    offered.handoff_to = "ZTL/34".into();
    // Our record never reaches accepted: a difference.
    let table = Table::new(vec![offered]);
    let mut report = Report::default();
    compare_handoffs(&[init, acc], &table, &mut report);
    let f = &report.figures[0];
    assert_eq!((f.compared, f.agree), (2, 1));
    assert_eq!(f.unexplained(), 1);
}

// Derivation: a sample of a flight the table never held, whose ZJX messages all end the plan,
// is the class of the held-flight figure and not unexplained.
// REQ: OA-MEAS-007
#[test]
fn a_sample_of_a_flight_that_ended_on_first_sight_has_that_class() {
    let mut dropped = eram(10_000, 5);
    dropped.controlling = Some(unit8(b"ZJX", b"12"));
    dropped.status = oa_fixm::STATUS_DROPPED;
    let mut report = Report::default();
    compare_flight_data(&[dropped], &Table::new(vec![]), &mut report);
    let owner = &report.figures[2];
    assert_eq!(owner.classes.get(&Class::EndedOnFirstSight), Some(&1));
    assert_eq!(owner.unexplained(), 0);
}

// REQ: OA-MEAS-008
#[test]
fn an_acceptance_the_owner_change_completed_within_the_lag_agrees() {
    let mut acc = eram(200_000, 1);
    acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
    acc.accepting = Some(unit8(b"ZTL", b"34"));
    // Our record: no handoff, the owner is the accepting unit.
    let table = Table::new(vec![ours_line(201_000, 1, 0, "ZTL/34", 0)]);
    let mut report = Report::default();
    compare_handoffs(&[acc], &table, &mut report);
    assert_eq!(report.figures[0].agree, 1);
}

// REQ: OA-MEAS-007
#[test]
fn an_acceptance_whose_offer_is_in_another_centres_copy_is_its_own_class() {
    let mut init = eram(100_000, 1);
    init.centre = *b"ZTL\0";
    init.handoff_event = oa_fixm::HANDOFF_INITIATION;
    init.receiving = Some(unit8(b"ZJX", b"34"));
    let mut acc = eram(200_000, 1);
    acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
    acc.accepting = Some(unit8(b"ZJX", b"34"));
    let table = Table::new(vec![ours_line(1_000, 1, 0, "ZTL/12", 0)]);
    let mut report = Report::default();
    compare_handoffs(&[init, acc], &table, &mut report);
    let f = &report.figures[0];
    assert_eq!(f.classes.get(&Class::OfferInOtherCopy), Some(&1));
    assert_eq!(f.unexplained(), 0);
}

// REQ: OA-MEAS-007
#[test]
fn an_acceptance_with_no_offer_in_the_run_has_that_class() {
    let mut acc = eram(100_000, 1);
    acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
    acc.accepting = Some(unit8(b"ZTL", b"34"));
    let mut report = Report::default();
    compare_handoffs(
        &[acc],
        &Table::new(vec![ours_line(1_000, 1, 0, "ZJX/12", 0)]),
        &mut report,
    );
    assert_eq!(
        report.figures[0].classes.get(&Class::NoOfferPublished),
        Some(&1)
    );
}

// Derivation: a completion the record does not show within 30 s is lost and listed, one told
// again inside 60 s is counted once, and an offer the record never held is counted apart.
// REQ: OA-MEAS-007
#[test]
fn completed_handoffs_and_offers_the_record_never_showed_are_counted_and_listed() {
    let message = |t, event, unit: &[u8; 2]| {
        let mut m = eram(t, 1);
        m.handoff_event = event;
        m.receiving = Some(unit8(b"ZTL", unit));
        m.accepting = Some(unit8(b"ZTL", unit));
        m
    };
    let rows = [
        message(100_000, oa_fixm::HANDOFF_INITIATION, b"34"),
        message(101_000, oa_fixm::HANDOFF_ACCEPTANCE, b"34"),
        message(102_000, oa_fixm::HANDOFF_TAKE_CONTROL, b"34"),
        message(300_000, oa_fixm::HANDOFF_ACCEPTANCE, b"56"),
    ];
    let table = Table::new(vec![ours_line(101_000, 1, 0, "ZTL/34", 0)]);
    let mut report = Report {
        updates_ms: Some((0, 1_000_000)),
        ..Report::default()
    };
    compare_handoffs(&rows, &table, &mut report);
    let (done, offers) = (&report.figures[1], &report.figures[2]);
    assert_eq!((done.compared, done.agree), (2, 1));
    assert_eq!((offers.compared, offers.agree), (1, 1));
    assert_eq!(done.other[0].1, 1);
    // The one missed was in the run's first 15 minutes.
    assert_eq!(done.other[1].1, 1);
    assert!(report
        .differences
        .iter()
        .any(|d| d.output == done.output && d.detail.ends_with("unit ZTL/56")));
}

// Derivation: an offer to 56 replaces the offer to 34 half a second later and the record shows 56;
// the pair to 78 and 90 the record shows neither of; 34 accepts at 300 s and in the same second
// offers on, and the record holds that handoff, from 34.
// REQ: OA-MEAS-007
#[test]
fn a_replaced_offer_the_record_shows_and_an_acceptance_offered_on_are_counted_apart() {
    let message = |t, event, unit: &[u8; 2]| {
        let mut m = eram(t, 1);
        m.handoff_event = event;
        m.receiving = Some(unit8(b"ZTL", unit));
        m.accepting = Some(unit8(b"ZTL", unit));
        m
    };
    let rows = [
        message(100_000, oa_fixm::HANDOFF_INITIATION, b"34"),
        message(100_500, oa_fixm::HANDOFF_UPDATE, b"56"),
        message(200_000, oa_fixm::HANDOFF_INITIATION, b"78"),
        message(200_500, oa_fixm::HANDOFF_UPDATE, b"90"),
        message(300_000, oa_fixm::HANDOFF_ACCEPTANCE, b"34"),
    ];
    let mut first = ours_line(101_000, 1, 0, "ZJX/12", oa_flight::HO_OFFERED);
    first.handoff_to = "ZTL/56".into();
    let cleared = ours_line(150_000, 1, 0, "ZJX/12", 0);
    let mut onward = ours_line(301_000, 1, 0, "ZJX/12", oa_flight::HO_OFFERED);
    onward.handoff_from = "ZTL/34".into();
    onward.handoff_to = "ZTL/11".into();
    let mut report = Report::default();
    compare_handoffs(
        &rows,
        &Table::new(vec![first, cleared, onward]),
        &mut report,
    );
    let (done, offers) = (&report.figures[1], &report.figures[2]);
    assert_eq!(offers.classes.get(&Class::OfferReplaced), Some(&1));
    // Both of the pair the record never showed.
    assert_eq!(offers.unexplained(), 2);
    assert_eq!((done.compared, done.agree), (1, 1));
    assert_eq!(done.other[2].1, 1);
}

// REQ: OA-MEAS-008
#[test]
fn stars_and_our_join_agree_on_an_address_and_a_plan_with_no_address_in_the_feed_is_a_class() {
    let mut ours = vec![ours_line(1_000, 1, 35_000, "ZJX/12", 0)];
    let mut no_addr = ours_line(1_000, 2, 35_000, "ZJX/12", 0);
    no_addr.callsign = "TST2".into();
    no_addr.addr = None;
    ours.push(no_addr);
    let table = Table::new(ours);
    let mk = |acid: &[u8; 8], addr: u32, alt: i32| Stars {
        recv_ns: 0,
        track: rec(100, 300_000_000, -800_000_000, Some(addr), false),
        acid: *acid,
        assigned_ft: Some(alt),
        assigned_beacon: None,
        coast: None,
        coasting: false,
        placeholder: false,
        gufi_key: None,
        cps: [0; 4],
        ocr: 0,
    };
    let stars = vec![
        mk(b"TST1\0\0\0\0", 0xabc001, 35_000),
        mk(b"TST2\0\0\0\0", 0xabc002, 35_000),
        mk(b"TST9\0\0\0\0", 0xabc003, 35_000),
    ];
    let mut zero = mk(b"TST1\0\0\0\0", 0xabc001, 0);
    zero.track.time_ms = 200_000;
    let mut stars = stars;
    stars.push(zero);
    let mut sfdps_row = eram(1_000, 2);
    sfdps_row.callsign = *b"TST2\0\0\0\0";
    let mut report = Report::default();
    compare_with_stars(
        &stars,
        &[sfdps_row],
        &HashMap::new(),
        (&table, &HashMap::new()),
        &mut report,
    );
    let join = &report.figures[0];
    assert_eq!((join.compared, join.agree), (4, 2));
    assert_eq!(join.classes.get(&Class::NoAddressInFeed), Some(&1));
    assert_eq!(join.classes.get(&Class::NotInCapture), Some(&1));
    let alt = &report.figures[1];
    // TST1 agrees; TST2's altitude agrees too; TST9 has no flight; a second TST1 record
    // carries 0, which is no assigned altitude.
    assert_eq!((alt.compared, alt.agree), (4, 2));
    assert_eq!(alt.classes.get(&Class::NoneAssigned), Some(&1));
}

// REQ: OA-MEAS-007
#[test]
fn flights_tsv_parses_to_lines_and_a_short_line_is_refused() {
    let text = "time_ns\tgufi\n5000000000\t00000000000000000000000000000001\tABC001\tZJX\tTST1\t2\t1\t35000\t0\t0\t0\tZJX/12\t0\t-\t-\t-\t0\n";
    let lines = parse_flights(text).unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(
        (lines[0].time_ms, lines[0].gufi, lines[0].addr),
        (5000, 1, Some(0xabc001))
    );
    assert_eq!(lines[0].owner, "ZJX/12");
    assert!(parse_flights("h\n1\t2\n").is_err());
}

// REQ: OA-MEAS-008
#[test]
fn a_stars_plan_with_an_sfdps_gufi_is_joined_by_it_and_not_by_callsign() {
    let mut flight = ours_line(1_000, 7, 35_000, "ZJX/12", 0);
    flight.callsign = "OTHER".into();
    let table = Table::new(vec![flight]);
    let mut gufi_of = HashMap::new();
    gufi_of.insert(text_key(b"us.fdps.test"), 7u128);
    let mut s = Stars {
        recv_ns: 0,
        track: rec(100, 300_000_000, -800_000_000, Some(0xabc001), false),
        acid: *b"TST1\0\0\0\0",
        assigned_ft: Some(35_000),
        assigned_beacon: None,
        coast: None,
        coasting: false,
        placeholder: false,
        gufi_key: Some(text_key(b"us.fdps.test")),
        cps: *b"C\0\0\0",
        ocr: 0,
    };
    let mut report = Report::default();
    compare_with_stars(&[s], &[], &gufi_of, (&table, &HashMap::new()), &mut report);
    // The flight is found by GUFI though its callsign is another; the owner is a centre unit.
    assert_eq!(report.figures[1].agree, 1);
    assert_eq!(report.figures[2].agree, 1);
    // The same record with a GUFI the capture lacks is a class, whatever the callsign says.
    s.gufi_key = Some(text_key(b"us.fdps.absent"));
    let mut report = Report::default();
    compare_with_stars(&[s], &[], &gufi_of, (&table, &HashMap::new()), &mut report);
    assert_eq!(
        report.figures[1].classes.get(&Class::NotInCapture),
        Some(&1)
    );
}

// REQ: OA-MEAS-008
#[test]
fn the_report_names_the_basis_and_a_hole_says_what_is_missing() {
    let mut report = Report::default();
    let mut f = Figure::new("tracks", Basis::Independent);
    f.compared = 4;
    f.agree = 3;
    f.differ(Class::Unexplained);
    report.figures.push(f);
    hole(
        "alerts",
        "no alert element in 100 messages".to_string(),
        &mut report,
    );
    let text = report.text();
    assert!(text.contains("== tracks [independent]"), "{text}");
    assert!(text.contains("agreement 75.00 %"), "{text}");
    assert!(text.contains("HOLE"), "{text}");
    assert!(report.differences_tsv().starts_with("output\tclass"));
}

// REQ: OA-MEAS-007
#[test]
fn a_plan_over_before_it_was_held_and_a_message_never_fed_are_classes_of_their_own() {
    let mut dropped = eram(10_000, 1);
    dropped.controlling = Some(unit8(b"ZJX", b"12"));
    dropped.status = oa_fixm::STATUS_DROPPED;
    let mut late = eram(200_000, 1);
    late.controlling = Some(unit8(b"ZJX", b"34"));
    late.status = oa_fixm::STATUS_ACTIVE;
    // The session holds the flight from 100 s on, with another owner than the late message's.
    let held = Table::new(vec![ours_line(100_000, 1, 35_000, "ZJX/12", 0)]);
    let mut report = Report {
        updates_ms: Some((0, 150_000)),
        ..Report::default()
    };
    // A second flight, first published after the last update: the session never had it.
    let mut unseen = eram(200_000, 2);
    unseen.status = oa_fixm::STATUS_ACTIVE;
    compare_flight_data(&[dropped, late, unseen], &held, &mut report);
    assert_eq!(
        report.figures[0].classes.get(&Class::AfterLastUpdate),
        Some(&1)
    );
    let owner = &report.figures[2];
    assert_eq!(owner.classes.get(&Class::EndedBeforeHeld), Some(&1));
    assert_eq!(owner.classes.get(&Class::AfterLastUpdate), Some(&1));
    assert_eq!(owner.unexplained(), 0);
    // A report of no run explains neither by the run.
    let mut report = Report::default();
    compare_flight_data(&[late], &held, &mut report);
    assert_eq!(report.figures[2].unexplained(), 1);
}

fn handoff(t_ms: i64, gufi: u128, event: u8, unit: &[u8; 2]) -> Eram {
    let mut m = eram(t_ms, gufi);
    m.handoff_event = event;
    m.receiving = Some(unit8(b"ZTL", unit));
    m.accepting = Some(unit8(b"ZTL", unit));
    m.transferring = Some(unit8(b"ZJX", b"12"));
    m
}

// Derivation: flight 1's offer is retracted 400 ms later, flight 2's is taken by another unit
// 600 ms later, flight 3's is stamped before an update already received, flight 4's is retracted
// 1.1 s later, which the record could have shown.
// REQ: OA-MEAS-007
#[test]
fn an_offer_gone_before_the_record_was_read_is_named_by_what_ended_it() {
    let mut stale = handoff(100_100, 3, oa_fixm::HANDOFF_INITIATION, b"34");
    stale.ts_ms = 99_000;
    let rows = [
        handoff(100_000, 1, oa_fixm::HANDOFF_INITIATION, b"34"),
        handoff(100_400, 1, oa_fixm::HANDOFF_RETRACTION, b"34"),
        handoff(100_000, 2, oa_fixm::HANDOFF_INITIATION, b"34"),
        handoff(100_600, 2, oa_fixm::HANDOFF_ACCEPTANCE, b"56"),
        handoff(100_095, 3, oa_fixm::HANDOFF_UPDATE, b"56"),
        stale,
        handoff(100_000, 4, oa_fixm::HANDOFF_INITIATION, b"34"),
        handoff(101_100, 4, oa_fixm::HANDOFF_RETRACTION, b"34"),
    ];
    let lines = (1..=4)
        .map(|g| ours_line(50_000, g, 0, "ZJX/12", 0))
        .collect();
    let mut report = Report::default();
    compare_handoffs(&rows, &Table::new(lines), &mut report);
    let offers = &report.figures[2];
    assert_eq!(offers.classes.get(&Class::OfferWithdrawn), Some(&1));
    assert_eq!(offers.classes.get(&Class::OfferTaken), Some(&1));
    assert_eq!(offers.classes.get(&Class::OutOfOrder), Some(&1));
    // Flight 3's other offer and flight 4's.
    assert_eq!(offers.unexplained(), 2);
}

// Derivation: flight 1's offer is shown and, 4 s later, the receiving unit has the flight; flight
// 2's receiving unit has it without the offer ever shown.
// REQ: OA-MEAS-007
#[test]
fn an_offer_shown_and_completed_before_the_sample_is_its_own_class_and_one_never_shown_is_not() {
    let rows = [
        handoff(100_000, 1, oa_fixm::HANDOFF_INITIATION, b"34"),
        handoff(100_000, 2, oa_fixm::HANDOFF_INITIATION, b"34"),
    ];
    let mut offered = ours_line(100_500, 1, 0, "ZJX/12", oa_flight::HO_OFFERED);
    offered.handoff_to = "ZTL/34".into();
    let lines = vec![
        offered,
        ours_line(104_000, 1, 0, "ZTL/34", 0),
        ours_line(104_000, 2, 0, "ZTL/34", 0),
    ];
    let mut report = Report::default();
    compare_handoffs(&rows, &Table::new(lines), &mut report);
    let events = &report.figures[0];
    assert_eq!(events.classes.get(&Class::DoneInLag), Some(&1));
    assert_eq!(events.unexplained(), 1);
}

// Derivation: the message names sector 12; unit 34 takes control 500 ms later, and 5 s after
// the message our record shows 34. The same record with no such message is unexplained.
// REQ: OA-MEAS-008
#[test]
fn a_unit_that_took_control_before_the_sample_is_its_own_class() {
    let mut first = eram(100_000, 1);
    first.controlling = Some(unit8(b"ZJX", b"12"));
    let take = handoff(100_500, 1, oa_fixm::HANDOFF_TAKE_CONTROL, b"34");
    let table = Table::new(vec![ours_line(100_600, 1, 0, "ZTL/34", 0)]);
    for (rows, class) in [
        (vec![first, take], Class::ControlTakenInLag),
        (vec![first], Class::Unexplained),
    ] {
        let mut report = Report::default();
        compare_flight_data(&rows, &table, &mut report);
        let classed = report
            .figures
            .iter()
            .filter(|f| f.output.starts_with("flight data: controlling unit"))
            .map(|f| f.classes.get(&class).copied())
            .collect::<Vec<_>>();
        assert_eq!(classed, [Some(1)]);
    }
}

// Derivation: STARS shows a terminal position holding the track at 100 s and 200 s. ERAM named
// ZJX 12 at 1 s and names a terminal unit at 230 s, so the first sample finds us showing what ERAM
// named and the second is inside a minute of the change. We show another unit than ERAM's for the
// second flight, and ERAM names none for the third. The fourth's newest unit is `???`, so we keep
// the unit before it and mark it in doubt.
// REQ: OA-MEAS-008
#[test]
fn an_ownership_difference_is_classed_by_what_eram_had_published() {
    let mut doubted = ours_line(1_000, 4, 0, "ZJX/12", 0);
    doubted.doubt = oa_flight::DOUBT_OWNER;
    let lines = vec![
        doubted,
        ours_line(1_000, 1, 0, "ZJX/12", 0),
        ours_line(1_000, 2, 0, "ZJX/99", 0),
        ours_line(1_000, 3, 0, "ZJX/12", 0),
    ];
    let named = |t, gufi, unit: &[u8; 3], sector: &[u8; 2]| {
        let mut m = eram(t, gufi);
        m.controlling = Some(unit8(unit, sector));
        m
    };
    let rows = [
        named(1_000, 1, b"ZJX", b"12"),
        named(230_000, 1, b"F11", b"1A"),
        named(1_000, 2, b"ZJX", b"12"),
        named(1_000, 4, b"???", b"1A"),
    ];
    let mut gufi_of = HashMap::new();
    let mut stars = Vec::new();
    for (gufi, key, t_s) in [
        (1u128, "a", 100),
        (1, "a", 200),
        (4, "d", 100),
        (2, "b", 100),
        (3, "c", 100),
    ] {
        gufi_of.insert(text_key(key.as_bytes()), gufi);
        stars.push(Stars {
            recv_ns: 0,
            track: rec(t_s, 300_000_000, -800_000_000, Some(0xabc001), false),
            acid: *b"TST1\0\0\0\0",
            assigned_ft: None,
            assigned_beacon: None,
            coast: None,
            coasting: false,
            placeholder: false,
            gufi_key: Some(text_key(key.as_bytes())),
            cps: *b"1A\0\0",
            ocr: 0,
        });
    }
    let mut report = Report::default();
    compare_with_stars(
        &stars,
        &rows,
        &gufi_of,
        (&Table::new(lines), &HashMap::new()),
        &mut report,
    );
    let own = &report.figures[2];
    for class in [
        Class::EramKeepsCentre,
        Class::UnitChangeNear,
        Class::Unexplained,
        Class::NoUnitPublished,
        Class::OwnerUnknown,
    ] {
        assert_eq!(own.classes.get(&class), Some(&1), "{class:?}");
    }
}

// Derivation: a record of another code, gross by position, is unexplained until the paths are
// asked; then it is another aircraft, and one of ours off is counted and stays unexplained.
// REQ: OA-MEAS-007
#[test]
fn what_the_paths_settle_leaves_the_unexplained() {
    let mut record = [rec(5, 300_000_000, -800_000_000, Some(0), false)];
    record[0].vx_e2 = Some(30_000);
    let mut tracks = Tracks::new(("a", "b"), true);
    let adsb = AdsbTimes::default();
    let checks = tracks.add(
        &mut record,
        frames(&[0xABC123]),
        &adsb,
        &RefFlags::default(),
    );
    let pair = *checks.first().unwrap();
    tracks.judged(&[(pair, Judged::OursOff), (pair, Judged::Another)]);
    let mut report = Report::default();
    tracks.finish(&mut report);
    let figure = &report.figures[0];
    assert_eq!(figure.unexplained(), 0);
    assert_eq!(figure.classes.get(&Class::AnotherAircraft), Some(&1));
    assert_eq!(figure.differing(), 1);
    let found = figure.other.iter().find(|o| o.0.starts_with("findings"));
    assert_eq!(found.map(|o| o.1), Some(1));
    assert_eq!(report.differences[0].class, Class::AnotherAircraft);
}

// Derivation: at 100 s ours holds no owner. A centre's flight first given a unit at 99.5 s is too
// new to have been taken in; the same unit named at 50 s is not.
// REQ: OA-MEAS-007
#[test]
fn an_owner_we_lack_of_a_unit_first_named_just_before_the_sample_is_a_class() {
    let table = Table::new(vec![ours_line(1_000, 7, 35_000, "/", 0)]);
    let mut gufi_of = HashMap::new();
    gufi_of.insert(text_key(b"us.fdps.test"), 7u128);
    let s = Stars {
        recv_ns: 0,
        track: rec(100, 300_000_000, -800_000_000, Some(0xabc001), false),
        acid: *b"TST1\0\0\0\0",
        assigned_ft: None,
        assigned_beacon: None,
        coast: None,
        coasting: false,
        placeholder: false,
        gufi_key: Some(text_key(b"us.fdps.test")),
        cps: *b"C\0\0\0",
        ocr: 0,
    };
    let class_of = |named_ms| {
        let mut row = eram(named_ms, 7);
        row.controlling = Some(unit8(b"F11", b"1A"));
        let mut report = Report::default();
        compare_with_stars(
            &[s],
            &[row],
            &gufi_of,
            (&table, &HashMap::new()),
            &mut report,
        );
        report.figures[2]
            .classes
            .keys()
            .copied()
            .collect::<Vec<_>>()
    };
    assert_eq!(class_of(99_500), [Class::UnitJustNamed]);
    assert_eq!(class_of(30_000), [Class::Unexplained]);
}

// Derivation: the aircraft says 400 kt, as we do, and the reference 300: the class of the report
// alone. Taken back by the paths, the pair is unexplained again.
// REQ: OA-MEAS-007
#[test]
fn a_class_of_the_report_alone_is_left_to_the_paths_and_taken_back() {
    let mut record = [rec(
        5,
        300_000_000,
        -800_000_000 + 5_000,
        Some(0xABC123),
        false,
    )];
    record[0].vx_e2 = Some(30_000);
    let mut tracks = Tracks::new(("a", "b"), true);
    let mut adsb = adsb_with(0xABC123, &[5]);
    adsb.gs.insert(0xABC123, vec![(5_000, 4_000)]);
    let checks = tracks.add(
        &mut record,
        frames(&[0xABC123]),
        &adsb,
        &RefFlags::default(),
    );
    let pair = *checks.iter().find(|c| c.older.is_some()).unwrap();
    assert_eq!(pair.older, Some(Class::ReferenceSpeedOff));
    tracks.judged(&[(pair, Judged::Unsettled)]);
    let mut report = Report::default();
    tracks.finish(&mut report);
    let figure = &report.figures[0];
    assert_eq!(figure.unexplained(), 1);
    assert_eq!(figure.classes.get(&Class::ReferenceSpeedOff), None);
    assert_eq!(report.differences[0].class, Class::Unexplained);
}

// Derivation: two compared, one agrees, the other is a fault of ours. Named, it is no longer
// unexplained, and it still counts against the agreement: 1 of 2, not 1 of 1.
// REQ: OA-MEAS-007
#[test]
fn a_fault_of_ours_is_named_and_still_counts_against_us() {
    let mut figure = Figure::new("a", Basis::Independent);
    (figure.compared, figure.agree) = (2, 1);
    figure.differ(Class::OursCoastedTurn);
    assert_eq!(figure.unexplained(), 0);
    assert_eq!(figure.rate_unexplained_only(), Some(0.5));
}
