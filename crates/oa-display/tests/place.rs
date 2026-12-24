//! Placing the targets a display was given on its own map: which fall on the map, where, and what
//! is counted of the rest.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::place::{target_place, targets_place, targets_place_seal, PlaceStats};
use oa_display::project::{projection_new, Projection};
use oa_display::traffic::*;

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn at(addr: u32, lat: i32, lon: i32) -> Target {
    Target {
        lat_e7: lat,
        lon_e7: lon,
        track_ddeg: NO_U16,
        gs_dkt: NO_U16,
        alt_ft: NO_ALT,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: [0; 8],
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

// REQ: OA-DIF-006
#[test]
fn targets_on_the_map_are_placed_in_the_order_given_and_the_rest_are_counted() {
    let proj = proj();
    let targets = [
        at(1, ORD.0, ORD.1),
        // Two degrees north: valid, and well off a 20 NM map.
        at(2, ORD.0 + 20_000_000, ORD.1),
        at(3, ORD.0 + 1_000_000, ORD.1 + 1_000_000),
        // Not a position on the globe.
        at(4, 950_000_000, 0),
    ];
    let mut set = targets_new(8).unwrap();
    let st = targets_place(&mut set, &proj, &targets);
    assert_eq!(
        st,
        PlaceStats {
            off_map: 1,
            added: 2,
            invalid_position: 1,
            unprojectable: 0
        }
    );
    let cols = targets_columns(&set);
    assert_eq!(cols.addr, [1, 3]);
    assert_eq!(targets_refused(&set), 0);
    // The places are the projection's, and the set is sealed to it for the later steps of the frame.
    let (x, y) = targets_screen(&set, &proj).expect("sealed");
    assert_eq!(x.len(), 2);
    for (i, t) in [targets[0], targets[2]].iter().enumerate() {
        let MapPos::On((px, py)) = map_position(&proj, t.lat_e7, t.lon_e7) else {
            panic!("on the map");
        };
        assert_eq!((x[i], y[i]), (px, py));
    }
}

// Derivation: the point opposite the centre on the projection's conformal sphere has no place on the plane:
// 180 / n degrees of longitude from the centre and its conformal latitude negated, for this centre
// 42.1843073 S, 91.9102399 E. It is a loss, not a target off the map.
// Break: count it as off the map.
// REQ: OA-DIF-006
#[test]
fn a_target_the_projection_cannot_place_is_counted_as_a_loss_and_not_as_off_the_map() {
    let mut set = targets_new(2).unwrap();
    let st = targets_place(&mut set, &proj(), &[at(1, -421_843_073, 919_102_399)]);
    assert_eq!(
        st,
        PlaceStats {
            unprojectable: 1,
            ..PlaceStats::default()
        }
    );
    assert!(targets_columns(&set).addr.is_empty());
}

// REQ: OA-DIF-006
#[test]
fn a_target_the_set_has_no_room_for_is_counted_by_the_set_and_not_as_placed() {
    let proj = proj();
    let targets = [
        at(1, ORD.0, ORD.1),
        at(2, ORD.0 + 100_000, ORD.1),
        at(3, ORD.0 + 200_000, ORD.1),
    ];
    let mut set = targets_new(2).unwrap();
    let st = targets_place(&mut set, &proj, &targets);
    assert_eq!((st.added, st.off_map), (2, 0));
    assert_eq!(targets_columns(&set).addr, [1, 2]);
    assert_eq!(targets_refused(&set), 1);
}

// REQ: OA-DIF-007
#[test]
fn targets_made_one_at_a_time_are_placed_as_the_table_of_them_is() {
    let proj = proj();
    let targets = [
        at(1, ORD.0, ORD.1),
        at(2, ORD.0 + 20_000_000, ORD.1),
        at(3, ORD.0 + 1_000_000, ORD.1 + 1_000_000),
        at(4, 950_000_000, 0),
        at(5, ORD.0 + 100_000, ORD.1),
    ];
    // A set with room for two: the third placeable target is refused by the set, as before.
    let mut table = targets_new(2).unwrap();
    let mut each = targets_new(2).unwrap();
    let from_table = targets_place(&mut table, &proj, &targets);
    let mut from_each = PlaceStats::default();
    for t in &targets {
        target_place(&mut each, &proj, t, &mut from_each);
    }
    targets_place_seal(&mut each, &proj);
    assert_eq!(from_each, from_table);
    assert_eq!(targets_columns(&each).addr, targets_columns(&table).addr);
    assert_eq!(targets_refused(&each), targets_refused(&table));
    assert_eq!(targets_screen(&each, &proj), targets_screen(&table, &proj));
}

// REQ: OA-DIF-006
#[test]
fn no_targets_place_nothing() {
    let mut set = targets_new(2).unwrap();
    let st = targets_place(&mut set, &proj(), &[]);
    assert_eq!(st, PlaceStats::default());
    assert!(targets_columns(&set).addr.is_empty());
}
