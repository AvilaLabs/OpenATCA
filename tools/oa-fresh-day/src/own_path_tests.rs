#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

const EAST_400: Motion = (400.0, 90.0);

/// Positions every five seconds of an aircraft going east at 360 kt on the equator: 0.5 NM, or
/// 83,333 units of 1e-7 degree, a step.
fn eastbound() -> Path {
    (0..=10)
        .map(|n| (i64::from(n) * 5_000, 0, n * 83_333))
        .collect()
}

// Derivation: 360 kt is a tenth of a mile a second; of five-second positions, the pair about 25 s
// gives it. A record with a neighbour 30 s after and none before has a path too. Past the end, and
// where the two around the record are over 40 s apart, there is none.
// REQ: OA-MEAS-007
#[test]
fn the_motion_is_made_of_the_positions_around_the_record() {
    let path = eastbound();
    let (kt, deg) = motion(Some(&path), 25_000).unwrap();
    assert!(
        (kt - 360.0).abs() < 0.5 && (deg - 90.0).abs() < 0.1,
        "{kt} {deg}"
    );
    let sparse = vec![path[0], path[6]];
    let (kt, _) = motion(Some(&sparse), 0).unwrap();
    assert!((kt - 360.0).abs() < 0.5, "{kt}");
    assert_eq!(motion(Some(&sparse), 35_000), None);
    assert_eq!(motion(Some(&vec![path[0], path[10]]), 0), None);
    assert_eq!(motion(Some(&path), 70_000), None);
    assert_eq!(motion(None, 25_000), None);
}

// Derivation: the reference's path goes east at 400 kt. A velocity north, or 300 kt, is off it.
// REQ: OA-MEAS-007
#[test]
fn the_velocity_off_the_path_is_named() {
    let north: Motion = (400.0, 0.0);
    let slow: Motion = (300.0, 90.0);
    let said =
        |theirs, ours, our_path| verdict((Some(theirs), Some(ours)), Some(EAST_400), our_path);
    let east = Some(EAST_400);
    assert!(said(north, EAST_400, east).starts_with("the reference's velocity is off"));
    assert!(said(EAST_400, slow, east).starts_with("FINDING"));
    assert!(said(EAST_400, north, Some(north)).starts_with("each agrees with its own"));
    assert!(said(EAST_400, EAST_400, east).starts_with("both velocities agree"));
    assert_eq!(
        verdict((east, east), None, east),
        "too few positions of the reference's track"
    );
}
