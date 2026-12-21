//! The rows the conflict alert is given for a track whose rate is not known by the 5 ft/s rule: a
//! range round the tracker's rate (OA-CA-087).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;

const ADDRESS: u32 = 1;

/// The row the conflict alert is given for `row` at `time_ns`.
fn given(s: &Surveillance, time_ns: i64, row: OutRow) -> CaTrack {
    let newest = [LiveRow {
        address: ADDRESS,
        order: 0,
        newest_ns: time_ns,
    }];
    let mut out = output_new(1);
    oa_track::output_push(&mut out, &row);
    let mut prepared = PreparedFrameRows {
        snapshot: output_new(1),
        ca_rows: Vec::new(),
        tracks: Vec::new(),
        flags: Vec::new(),
        msaw_rows: Vec::new(),
        msaw_altitude_source_unknown: 0,
        ca_rate_unknown_rows: 0,
        ca_rate_unknown_causes: [0; RATE_CAUSES],
        ca_rate_outcomes: [0; RATE_OUTCOMES],
        msaw_rate_unknown_rows: 0,
        duplicate_rows_replaced: 0,
        live_without_row: Vec::new(),
        live_now: Vec::new(),
    };
    append_current_track_row(s, time_ns, &out, &newest, ADDRESS, 0, &mut prepared).expect("row");
    prepared.ca_rows[0]
}

fn session() -> Surveillance {
    surveillance_new(super::test_model(), super::test_config(100.0)).expect("session")
}

// REQ: OA-CA-087
#[test]
fn a_track_with_a_rate_deviation_of_6_to_20_ft_per_s_is_given_a_range_of_six_sigma() {
    let s = session();
    // Known at 5 ft/s: no range, the rate itself is given. Above 5 ft/s: the tracker's rate and
    // 6 sigma either side, in steps of 4 ft/min: 6 * 6 ft/s = 36 ft/s = 2,160 ft/min = 540 steps.
    for (var, expect) in [
        (25.0_f32, None),
        (36.0, Some(540)),
        (400.0, Some(1800)),
        (401.0, None),
    ] {
        let mut row = rate_row(O_HAS_ALT, 600.0, var);
        row.lat_e7 = 0;
        let ca = given(&s, 0, row);
        match expect {
            Some(half) => {
                assert!(ca.vrate_fpm.is_nan(), "var {var}");
                assert_eq!(
                    (ca.tracker_rate_q4, ca.tracker_half_q4),
                    (150, half),
                    "var {var}"
                );
            }
            None => assert_eq!(ca.tracker_half_q4, oa_ca::NO_TRACKER_RANGE, "var {var}"),
        }
    }
    // Without an altitude, or with a rate that is not a number, none is given.
    assert_eq!(
        tracker_rate_range(false, 600.0, 36.0).1,
        oa_ca::NO_TRACKER_RANGE
    );
    assert_eq!(
        tracker_rate_range(true, f32::NAN, 36.0).1,
        oa_ca::NO_TRACKER_RANGE
    );
    assert_eq!(
        tracker_rate_range(true, 600.0, f32::NAN).1,
        oa_ca::NO_TRACKER_RANGE
    );
    // A rate beyond what the field holds is no rate.
    assert_eq!(
        tracker_rate_range(true, 200_000.0, 36.0).1,
        oa_ca::NO_TRACKER_RANGE
    );
}

// REQ: OA-CA-087
#[test]
fn a_track_whose_bound_was_raised_on_a_fast_reported_rate_is_given_no_range() {
    let mut s = session();
    // A report of -19,264 ft/min at the cycle: the bound is raised to 23,117 and the tracker's rate,
    // which may be the one discarded, is not given as a range, whatever its deviation.
    s.fast_rates.insert(
        ADDRESS,
        FastRate {
            source_ns: 0,
            rate_fpm: -19_264,
        },
    );
    let mut row = rate_row(O_HAS_ALT, 600.0, 36.0);
    row.lat_e7 = 0;
    let ca = given(&s, 0, row);
    assert!(ca.vrate_fpm.is_nan());
    assert_eq!(ca.bound_fpm, 23_117);
    assert_eq!(ca.tracker_half_q4, oa_ca::NO_TRACKER_RANGE);
    // The same row with no fast report is given its range.
    let s = session();
    let mut row = rate_row(O_HAS_ALT, 600.0, 36.0);
    row.lat_e7 = 0;
    assert_eq!(given(&s, 0, row).tracker_half_q4, 540);
}
