//! Which pairs a probe cycle evaluates when its work budget cannot hold them all.

use super::*;

// Over budget the pairs of smallest separation are evaluated first, wherever they are in the
// table.
// REQ: OA-REG-073
#[test]
fn over_budget_the_closest_pairs_are_evaluated_first_whatever_their_table_order() {
    let points = [point(200_000_000)];
    let inputs = row_of_flights(&[0, 40_000, 80_000, 80_500], &points);
    let flights: Vec<_> = inputs.iter().map(entry).collect();
    let one = cycle_with(&flights, 4, 1, NO_VOLUMES);
    assert_eq!((one.pairs_probed, one.pairs_deferred), (1, 5));
    // Flights 3 and 4 are the closest pair: they were evaluated, the others deferred.
    assert_eq!(deferred_counts(&one), vec![3, 3, 2, 2]);
    let three = cycle_with(&flights, 4, 3, NO_VOLUMES);
    // The next closest are 1-2, 2-3 (4 million apart) and then 3-4 is first; flights 1-3 and
    // 2-4 follow at about 8 and 4 million: the three nearest are 3-4, 2-3 and 2-4 or 1-2.
    assert_eq!(three.pairs_probed, 3);
    assert_eq!(three.pairs_deferred, 3);
    assert_eq!(deferred_counts(&three).iter().sum::<u32>(), 6);
}

// Derivation: 1 and 2 start 27.8 km apart and close slowly: inside 9,260 m after some 18
// minutes. 3 and 4, 3 degrees north, are head on 60 km apart at 200 m/s closing: inside it in
// about 250 s. With room for one pair it is 3 and 4, though 1 and 2 are nearer now; with room
// for all both pairs alert.
// REQ: OA-REG-073
#[test]
fn over_budget_the_soonest_loss_is_not_left_out_for_a_nearer_pair() {
    let at = |number, lat_e7, lon_e7| Spec {
        lat_e7,
        ..spec(number, lon_e7, 1_000_000)
    };
    let points = [
        [point(200_000_000)],
        [point(15_000_000)],
        [point_at(30_000_000, 200_000_000)],
        [point_at(30_000_000, -200_000_000)],
    ];
    let inputs = [
        flight_of(&at(1, 0, 0), &points[0]),
        flight_of(&at(2, 2_500_000, 0), &points[1]),
        flight_of(&at(3, 30_000_000, 0), &points[2]),
        flight_of(&at(4, 30_000_000, 5_400_000), &points[3]),
    ];
    let flights: Vec<_> = inputs.iter().map(entry).collect();
    let all = cycle_with(&flights, 4, 64, NO_VOLUMES);
    assert_eq!(all.pairs_deferred, 0);
    assert!(all.aircraft.iter().all(|row| row.alerts.len() == 1));
    let one = cycle_with(&flights, 4, 1, NO_VOLUMES);
    assert_eq!(deferred_counts(&one), vec![1, 1, 0, 0]);
}

// Equal separations are broken by the lower flight address, then the higher.
// REQ: OA-REG-073
#[test]
fn equal_separations_are_broken_by_the_lower_address_then_the_higher() {
    let points = [point(200_000_000)];
    // Flight 1 in the middle; 2 and 3 equally far either side; 2 and 3 are twice as far apart.
    let inputs = row_of_flights(&[0, 100_000, -100_000], &points);
    let flights: Vec<_> = inputs.iter().map(entry).collect();
    let cycle = cycle_with(&flights, 3, 1, NO_VOLUMES);
    // Flights 1-2 (addresses 1, 2) beat 1-3 (1, 3), and both beat 2-3.
    assert_eq!(deferred_counts(&cycle), vec![1, 1, 2]);
    // Table order does not decide it: the same flights listed in another order.
    let reordered = [flights[2].key, flights[0].key, flights[1].key];
    let shuffled: Vec<_> = [&inputs[2], &inputs[0], &inputs[1]]
        .into_iter()
        .map(|input| entry(input))
        .collect();
    let cycle = cycle_with(&shuffled, 3, 1, NO_VOLUMES);
    let by_key = |key| {
        cycle
            .aircraft
            .iter()
            .position(|row| row.key == key)
            .unwrap()
    };
    assert_eq!(deferred_counts(&cycle)[by_key(reordered[0])], 2);
    assert_eq!(deferred_counts(&cycle)[by_key(reordered[1])], 1);
    assert_eq!(deferred_counts(&cycle)[by_key(reordered[2])], 1);
}
