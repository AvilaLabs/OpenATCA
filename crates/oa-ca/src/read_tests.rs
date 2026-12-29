//! Cases from an independent reading of the RVSM minimum. Every value is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_safety::inhibit::inhibits_new;

use crate::ahead::WORK_MAX;
use crate::ahead_oracle::at;
use crate::ahead_work_tests::{abreast, cycle, square};
use crate::ca_open;
use crate::types::CaTrack;

/// Two level aircraft 1 km apart, 1,500 ft apart, far below FL 290 and far from the square.
fn low_pair(no_rvsm: bool) -> [CaTrack; 2] {
    let one = |addr, north, alt| at(addr, (north, 200_000.0), (0.0, 100.0), alt);
    let mut pair = [one(11, 0.0, 5_000.0), one(12, 1_000.0, 6_500.0)];
    pair[0].no_rvsm = no_rvsm;
    pair
}

/// The pairs walked and the alerts open after one cycle of the low pair and of a pair lost only by a
/// later place's minimum, with `work` for later places.
fn run(no_rvsm: bool, work: u64) -> (u64, u64, usize) {
    let mut rows = low_pair(no_rvsm).to_vec();
    rows.extend(abreast(21, 0.0, 16_000.0));
    let mut st = square();
    let out = cycle(&mut st, 10, &rows, work, &mut inhibits_new());
    (
        out.stats.ahead_pairs,
        out.stats.not_looked_ahead,
        ca_open(&st).len(),
    )
}

#[test]
fn a_low_pair_with_an_unapproved_aircraft_takes_no_look_ahead_work() {
    let plain = run(false, WORK_MAX);
    let unapproved = run(true, WORK_MAX);
    assert_eq!(unapproved.0, plain.0, "{plain:?} {unapproved:?}");
}

#[test]
fn a_low_pair_with_an_unapproved_aircraft_does_not_cost_another_pair_its_alert() {
    let plain = run(false, 1);
    let unapproved = run(true, 1);
    assert_eq!(unapproved.2, plain.2, "{plain:?} {unapproved:?}");
}

#[test]
fn an_unapproved_aircraft_level_at_fl290_reading_25_feet_low_is_held_to_2000_feet() {
    let one = |addr, north, alt| at(addr, (north, 200_000.0), (0.0, 100.0), alt);
    let mut pair = [one(11, 0.0, 28_975.0), one(12, 1_000.0, 30_500.0)];
    pair[0].no_rvsm = true;
    let mut st = square();
    cycle(&mut st, 10, &pair, WORK_MAX, &mut inhibits_new());
    assert_eq!(ca_open(&st).len(), 1);
}
