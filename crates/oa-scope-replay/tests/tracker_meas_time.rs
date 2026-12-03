//! The tracker's own measurement time reaches the stand-alone replay's rows (OA-TRK-430,
//! OA-DSP-099): a track whose later reports the tracker refused, or that coasts, shows an age that
//! grows from the last report APPLIED, and the `OLD` boundary is the 30 s limit on both sides.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::project::projection_new;
use oa_display::traffic::{
    targets_columns, targets_new, T_MEASUREMENT_AGE_UNKNOWN, T_MEASUREMENT_OLD,
};
use oa_scope_replay::adapt::{meas_index, row_columns, row_columns_with_meas, ColumnBuf};
use oa_scope_replay::rows::{targets_at, Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{
    output_clear, output_new, output_new_with_meas, tracker_advance, tracker_new, tracker_update,
    Measurement, TrackOutput, DEFAULT_CONFIG, M_HAS_VEL, NO_IDENT, O_COAST,
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;
/// 100 m/s east at this latitude, in 1e-7 degrees of longitude per second.
const LON_PER_S: i32 = 13_500;
const ADDR: u32 = 0xA1B2C3;

fn meas(k: i64, lat_off_e7: i32) -> Measurement {
    Measurement {
        toa_ns: T0 + k * S,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [4.0, 0.0, 4.0],
        vel_east_mps: 100.0,
        vel_north_mps: 0.0,
        lat_e7: ORD.0 + lat_off_e7,
        lon_e7: ORD.1 + LON_PER_S * k as i32,
        alt_ft: 10_000,
        vrate_fpm: 0,
        addr: ADDR,
        alt_quant_ft: 25,
        sensor: 1,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// Ten reports applied (seconds 0 to 9), then `later` more that the tracker is given.
fn run(later: &[Measurement], advance_to_s: i64, out: &mut TrackOutput) -> Vec<Measurement> {
    let mut t = tracker_new(&DEFAULT_CONFIG).unwrap();
    let mut all: Vec<Measurement> = (0..10).map(|k| meas(k, 0)).collect();
    all.extend_from_slice(later);
    for m in &all {
        tracker_update(&mut t, m, out);
    }
    tracker_advance(&mut t, T0 + advance_to_s * S, out);
    all
}

fn store_of(o: &TrackOutput, heard: Option<&[Measurement]>) -> RowStore {
    let mut buf = ColumnBuf::default();
    let mut s = RowStore::default();
    match heard {
        Some(h) => store_add(
            &mut s,
            &row_columns_with_meas(o, &mut buf, &meas_index(h)),
            i64::MIN,
        ),
        None => store_add(&mut s, &row_columns(o, &mut buf), i64::MIN),
    }
    .unwrap();
    assert_eq!(store_finish(&mut s), 0);
    s
}

/// The measurement-age flags and the age shown at frame time `at`.
fn shown_at(store: &RowStore, at: i64) -> (u16, u16) {
    let mut set = targets_new(2).unwrap();
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 0).unwrap();
    targets_at(
        store,
        &Callsigns::default(),
        at,
        &DEFAULT_CONVERT,
        &proj,
        &mut set,
    );
    let c = targets_columns(&set);
    (
        c.flags[0] & (T_MEASUREMENT_OLD | T_MEASUREMENT_AGE_UNKNOWN),
        c.meas_age_s[0],
    )
}

// REQ: OA-TRK-430
#[test]
fn every_row_carries_the_time_of_the_last_applied_report_and_a_refused_one_is_never_it() {
    // Three reports 111 km north (refused: fewer than the five that make a resync), then silence.
    let later: Vec<Measurement> = (10..13).map(|k| meas(k, 1_000_000)).collect();
    let mut o = output_new_with_meas(256);
    run(&later, 60, &mut o);
    assert!(o.record_meas && o.meas_ns.len() == o.t_ns.len() && o.t_ns.len() > 40);
    for (i, &m) in o.meas_ns.iter().enumerate() {
        // Never a refused report's time (second 10 or later), never later than the row.
        assert!(
            (T0 + S..=T0 + 9 * S).contains(&m) && m <= o.t_ns[i],
            "row {i}: {m}"
        );
    }
    // The ticks after the last applied report all carry exactly that report's time.
    let ticks: Vec<usize> = (0..o.t_ns.len())
        .filter(|&i| o.t_ns[i] > T0 + 12 * S)
        .collect();
    assert!(ticks.len() > 30);
    assert!(ticks.iter().all(|&i| o.meas_ns[i] == T0 + 9 * S));
}

// REQ: OA-TRK-430
#[test]
fn a_table_made_without_the_column_carries_nothing_and_the_rows_show_old_unknown() {
    let mut o = output_new(256);
    run(&[], 60, &mut o);
    assert!(!o.record_meas && o.meas_ns.is_empty() && o.meas_ns.capacity() == 0);
    let store = store_of(&o, None);
    let (flags, age) = shown_at(&store, T0 + 20 * S);
    assert_eq!((flags, age), (T_MEASUREMENT_AGE_UNKNOWN, 0));
}

// REQ: OA-DSP-099
#[test]
fn refused_reports_do_not_freshen_the_age_and_the_old_boundary_is_30_s_from_the_last_applied() {
    let later: Vec<Measurement> = (10..13).map(|k| meas(k, 1_000_000)).collect();
    let mut o = output_new_with_meas(256);
    let heard = run(&later, 60, &mut o);
    let own = store_of(&o, None);
    // The same run into a table without the column, given the heard-index instead.
    let mut plain = output_new(256);
    run(&later, 60, &mut plain);
    let by_heard = store_of(&plain, Some(&heard));
    let last = T0 + 9 * S;
    // One millisecond under the limit: no mark. At the limit: `OLD 30`. Later: the age grows.
    assert_eq!(shown_at(&own, last + 30 * S - 1_000_000), (0, 0));
    assert_eq!(shown_at(&own, last + 30 * S), (T_MEASUREMENT_OLD, 30));
    assert_eq!(shown_at(&own, last + 45 * S), (T_MEASUREMENT_OLD, 45));
    // The heard-index counts the refused report at second 12 and shows this 33 s as 30 s.
    let at = last + 33 * S;
    assert_eq!(shown_at(&own, at), (T_MEASUREMENT_OLD, 33));
    assert_eq!(shown_at(&by_heard, at), (T_MEASUREMENT_OLD, 30));
}

// REQ: OA-DSP-099
#[test]
fn a_coasting_track_ages_from_its_last_applied_report() {
    let mut o = output_new_with_meas(256);
    run(&[], 80, &mut o);
    assert!(o.flags.iter().any(|f| f & O_COAST != 0));
    let store = store_of(&o, None);
    let last = T0 + 9 * S;
    assert_eq!(shown_at(&store, last + 29 * S), (0, 0));
    assert_eq!(shown_at(&store, last + 30 * S), (T_MEASUREMENT_OLD, 30));
    assert_eq!(shown_at(&store, last + 60 * S), (T_MEASUREMENT_OLD, 60));
    // A cleared table keeps recording.
    output_clear(&mut o);
    assert!(o.record_meas && o.meas_ns.is_empty());
}
