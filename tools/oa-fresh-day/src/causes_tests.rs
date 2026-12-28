#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::feeds::Named;

const ZJX_CODE: [u8; 4] = *b"ZJX\0";

fn heard(addr: u32, seconds: &[i64]) -> AdsbTimes {
    let mut a = AdsbTimes::default();
    a.all
        .insert(addr, seconds.iter().map(|s| s * 1000).collect());
    a
}

fn eastbound(time_ms: i64) -> (Track, Own) {
    let record = Track {
        time_ms,
        lat_e7: 300_000_000,
        lon_e7: -800_000_000,
        alt_ft: Some(30_000),
        vx_e2: Some(20_000),
        vy_e2: Some(0),
        vvert: None,
        addr: Some(9),
        track_num: None,
        beacon: None,
        adsb: Some(false),
        src: *b"A80\0",
    };
    let own = Own {
        time_ns: time_ms * 1_000_000,
        lat_e7: 300_000_000,
        lon_e7: -800_000_000,
        alt_ft: 30_000,
        east_mmps: 0,
        north_mmps: 102_889,
    };
    (record, own)
}

fn message(recv_s: i64, address: Option<u32>, feet: i32) -> Eram {
    Eram {
        recv_ms: recv_s * 1000,
        ts_ms: recv_s * 1000,
        gufi: 1,
        centre: ZJX_CODE,
        callsign: *b"TST1\0\0\0\0",
        address,
        adsb_address: None,
        status: 2,
        assigned_form: if feet == 0 {
            0
        } else {
            oa_fixm::ALT_FORM_SIMPLE
        },
        assigned_ft: feet,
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

fn line(addr: Option<u32>, feet: i32) -> Ours {
    Ours {
        time_ms: 0,
        gufi: 1,
        addr,
        centre: "ZJX".into(),
        callsign: "TST1".into(),
        plan_state: 2,
        assigned_form: if feet == 0 { 0 } else { oa_flight::ALT_SIMPLE },
        assigned_a: feet,
        assigned_b: 0,
        interim_form: 0,
        interim_a: 0,
        owner: "-".into(),
        handoff_state: 0,
        handoff_from: "-".into(),
        handoff_to: "-".into(),
        handoff_accepted: "-".into(),
        doubt: 0,
    }
}

// REQ: OA-MEAS-007
#[test]
fn a_record_before_the_second_report_has_no_track_to_be_beside() {
    assert_eq!(
        no_track(&heard(9, &[101]), 9, 100_000),
        Some(Class::NoReportYet)
    );
    assert_eq!(
        no_track(&heard(9, &[30]), 9, 100_000),
        Some(Class::NoReportYet)
    );
    assert_eq!(
        no_track(&heard(9, &[99]), 9, 100_000),
        Some(Class::Unconfirmed)
    );
    assert_eq!(
        no_track(&heard(9, &[90, 100]), 9, 100_000),
        Some(Class::Unconfirmed)
    );
    assert_eq!(no_track(&heard(9, &[90, 98]), 9, 100_000), None);
}

// REQ: OA-MEAS-007
#[test]
fn a_sample_stars_has_no_record_beside_is_named_by_what_was_looked_up() {
    let adsb = heard(9, &[95]);
    for (addr, t_s, elsewhere, class) in [
        (NON_ICAO | 9, 100, false, Class::NoIcaoAddress),
        (9, 106, true, Class::OursCoasting),
        (9, 200, true, Class::Unexplained),
        (9, 100, true, Class::StarsOtherTimes),
        (9, 100, false, Class::StarsNever),
    ] {
        assert_eq!(not_recorded(&adsb, addr, t_s * 1000, elsewhere), class);
    }
}

// Derivation: the record flies east and our track north, both at 200 kt. The aircraft reported
// both headings within 15 s only in the first case.
// REQ: OA-MEAS-007
#[test]
fn two_trackers_that_each_hold_a_value_the_aircraft_reported_differ_in_time() {
    let (record, own) = eastbound(100_000);
    let mut adsb = AdsbTimes::default();
    adsb.gs.insert(9, vec![(92_000, 2000)]);
    adsb.trk.insert(9, vec![(92_000, 3599), (104_000, 900)]);
    assert_eq!(own_times(&adsb, 9, &record, &own), Some(Class::OwnTimes));
    adsb.trk.insert(9, vec![(104_000, 900)]);
    assert_eq!(own_times(&adsb, 9, &record, &own), None);
}

// REQ: OA-MEAS-007
#[test]
fn an_address_only_eram_uses_is_the_feeds_and_one_we_hold_against_it_is_not() {
    let rows = [message(10, Some(0xa), 0)];
    let published = Published::new(&rows, ZJX_CODE);
    let named = Named {
        name: *b"TST1\0\0\0\0",
        first_ms: 0,
        last_ms: 0,
    };
    let names = Names::from([(0xb, vec![named])]);
    let of =
        |held: u32| published.address_class(&[&line(Some(held), 0)], (0xb, "TST1", 20_000), &names);
    assert_eq!(of(0xa), Class::FeedAddressOther);
    assert_eq!(of(0xc), Class::Unexplained);
    assert!(published.first_after(None, "TST1", 12_000));
    assert!(!published.first_after(None, "TST1", 20_000));
}

// REQ: OA-MEAS-007
#[test]
fn an_altitude_of_stars_is_placed_in_what_eram_published_only_when_ours_is_the_newest() {
    let rows = [
        message(10, None, 30_000),
        message(20, None, 32_000),
        message(200, None, 34_000),
    ];
    let published = Published::new(&rows, ZJX_CODE);
    let of =
        |held: i32, theirs: i32| published.altitude_class(&[&line(None, held)], theirs, 100_000);
    assert_eq!(of(32_000, 30_000), Some(Class::StarsAltitudeEarlier));
    assert_eq!(of(32_000, 34_000), Some(Class::StarsAltitudeLater));
    assert_eq!(of(32_000, 9_000), Some(Class::StarsAltitudeOwn));
    assert_eq!(of(30_000, 32_000), None);
    assert_eq!(
        published.altitude_class(&[&line(None, 0)], 30_000, 5_000),
        Some(Class::NoneAssignedYet)
    );
}

// Derivation: the message stamped 30 s is received before the one stamped 29 s, which carries
// STARS's 4,000 ft; ours holds the later stamp's 3,900. With the stamps the other way round ours
// is the older word, and no class names it.
// REQ: OA-MEAS-007
#[test]
fn ours_of_the_later_stamped_message_against_one_received_after_it_is_out_of_order() {
    let of = |first_ts: i64, second_ts: i64| {
        let mut rows = [message(30, None, 3_900), message(31, None, 4_000)];
        rows[0].ts_ms = first_ts;
        rows[1].ts_ms = second_ts;
        Published::new(&rows, ZJX_CODE).altitude_class(&[&line(None, 3_900)], 4_000, 40_000)
    };
    assert_eq!(of(30_000, 29_000), Some(Class::OutOfOrder));
    assert_eq!(of(29_000, 30_000), None);
}

// Derivation: the flight of GUFI 1 is first published at 100 s though its name was at 10 s.
// REQ: OA-MEAS-007
#[test]
fn a_flight_named_by_its_gufi_is_published_later_by_its_own_first_message() {
    let mut old = message(10, None, 0);
    old.gufi = 2;
    let rows = [old, message(100, None, 0)];
    let published = Published::new(&rows, ZJX_CODE);
    assert!(published.first_after(Some(1), "TST1", 90_000));
    assert!(!published.first_after(None, "TST1", 90_000));
    assert!(!published.first_after(Some(1), "TST1", 120_000));
}

// Derivation: the centre's one message of the flight completes the plan, 100 s before the record;
// with a message that does not end it, or one received after the record only, there is a plan.
// REQ: OA-MEAS-007
#[test]
fn a_flight_whose_every_message_ends_the_plan_is_ended_on_first_sight() {
    let said = |rows: &[Eram]| {
        let published = Published::new(rows, ZJX_CODE);
        published.absent((Some(1), "TST1"), 200_000, Class::Unexplained)
    };
    let mut done = message(100, None, 0);
    done.status = oa_fixm::STATUS_COMPLETED;
    assert_eq!(said(std::slice::from_ref(&done)), Class::EndedOnFirstSight);
    assert_eq!(said(&[done, message(150, None, 0)]), Class::Unexplained);
    assert_eq!(said(&[message(300, None, 0)]), Class::PublishedLater);
}
