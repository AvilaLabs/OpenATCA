//! Who a unit of the flight table is, by the designators and the feed's codes configured, and who has
//! a flight by it (OA-IFC-032, OA-IFC-033).

use super::*;
use oa_regional_session::interfacility::{ConfigError, Facility};

/// The feed's word for who has a flight.
fn fed(code: &[u8; 4], sector: &[u8; 4]) -> FlightOperation {
    FlightOperation::SetOwnerFromFeed {
        unit_code: *code,
        sector_code: *sector,
    }
}

/// A handoff of the first flight from us to the neighbour, offered, accepted and confirmed.
fn handed_over(world: &mut World) {
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.accept().expect("asked");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0), (HO_ACCEPTED, false));
    assert_eq!(world.handoff(THEM, 0), (HO_ACCEPTED, false));
}

// The flight feed names a facility by its own code, with a sector: a flight it gives to us is ours
// to offer, one it gives to the neighbour is the neighbour's, and nothing is told of either. An
// owner in another sector than the one that accepted ends the handoff too, so that the neighbour can
// hand the flight back.
// REQ: OA-IFC-032, OA-IFC-033
#[test]
fn a_flight_the_feed_owns_is_handed_over_and_back_with_nothing_told() {
    let mut world = World::owned(2, 1, Some(fed(b"ZMP\0", b"07\0\0")));
    world.pass(60);
    handed_over(&mut world);
    for side in [US, THEM] {
        record(&mut world, side, fed(b"ZDC\0", b"43\0\0"));
    }
    world.pass(60);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
    let now = world.now_ns();
    let side = &mut world.sides[THEM];
    side.ifc
        .offer_handoff(0, now, key(0), place(), *b"07", &mut side.flights)
        .expect("offered back");
    world.pump();
    world.pass(60);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, false));
    for side in [US, THEM] {
        assert!(
            world.sides[side].told.is_empty(),
            "{:?}",
            world.sides[side].told
        );
    }
}

// A code nobody has configured is another facility, not no owner: it differs from a neighbour that
// says it is us, and it is the same as another or as a third one the other side has a name for.
// REQ: OA-IFC-032, OA-IFC-033
#[test]
fn an_owner_no_code_is_configured_for_is_another_facility_and_not_none() {
    let mut world = World::pair();
    record(&mut world, US, fed(b"ZNY\0", b"21\0\0"));
    world.pass(60);
    assert!(world.told(US, "CHECK AB000: KZDC SAYS KZMP HAS IT; HERE ELSEWHERE"));
    assert!(world.told(THEM, "CHECK AB000: KZMP SAYS ELSEWHERE; HERE KZMP HAS IT"));
    assert!(world.handoff(US, 0).1 && world.handoff(THEM, 0).1);
    record(&mut world, THEM, fed(b"ZNY\0", b"21\0\0"));
    world.pass(12);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    // We have a name for the third one and the first neighbour has none.
    let mut world = World::new(3, 1);
    for side in [US, THEM, OTHER] {
        record(&mut world, side, fed(b"ZWG\0", b"11\0\0"));
    }
    world.pass(60);
    for side in [US, THEM, OTHER] {
        assert!(
            world.sides[side].told.is_empty(),
            "{:?}",
            world.sides[side].told
        );
    }
}

// The unit that accepted has the flight only till an owner is written after the accept: an owner
// the feed writes on one side then is a difference, though both tables show the handoff accepted.
// REQ: OA-IFC-032
#[test]
fn an_owner_written_after_an_accept_is_the_one_that_has_the_flight() {
    let mut world = World::pair();
    handed_over(&mut world);
    world.pass(60);
    assert!(world.sides[US].told.is_empty() && world.sides[THEM].told.is_empty());
    record(&mut world, US, fed(b"ZMP\0", b"08\0\0"));
    world.pass(60);
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
    assert!(world.told(US, "CHECK AB000: KZDC SAYS KZDC HAS IT; HERE KZMP HAS IT"));
    assert!(world.told(THEM, "CHECK AB000: KZMP SAYS KZMP HAS IT; HERE KZDC HAS IT"));
}

// No owner in either table is no difference, until one side had one: then nobody has a flight that
// somebody had, and it is told.
// REQ: OA-IFC-032
#[test]
fn no_owner_on_either_side_is_told_only_when_somebody_had_the_flight() {
    let mut world = World::owned(2, 1, None);
    world.pass(120);
    assert!(world.sides[US].told.is_empty() && world.sides[THEM].told.is_empty());
    record(&mut world, US, fed(b"ZMP\0", b"07\0\0"));
    world.pass(60);
    assert!(world.sides[US].told.is_empty() && world.sides[THEM].told.is_empty());
    record(&mut world, US, FlightOperation::Cancel);
    world.pass(60);
    assert!(world.told(THEM, "CHECK AB000: KZMP SAYS NOT HELD; HERE NO OWNER"));
}

// A point-out is cancelled in the book though the feed has written our facility as the owner in its
// own code since it was asked.
// REQ: OA-IFC-031, OA-IFC-033
#[test]
fn a_point_out_is_cancelled_though_the_owner_was_written_in_another_code_since() {
    let mut world = World::pair();
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc
        .request_point_out(0, now, key(0), place(), *b"42", &mut side.flights)
        .expect("asked");
    world.pump();
    world.deliver_all();
    record(&mut world, US, fed(b"ZMP\0", b"08\0\0"));
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc
        .cancel_point_out(0, now, key(0), &mut side.flights)
        .expect("cancelled");
    assert_eq!(po_len(flight_pointouts(&side.flights)), 0);
}

// The designator and the feed's codes are both configured, neither is made from the other, and one
// that would stand for two facilities, or for none, stops the start with what is wrong.
// REQ: OA-IFC-033
#[test]
fn a_facility_with_no_feed_code_or_one_used_twice_is_refused_at_the_start() {
    let refused =
        |name: &[u8; 4], codes: &[&str]| Facility::new(*name, codes).expect_err("refused");
    let text = |error: IfcError| match error {
        IfcError::Config(error) => error.to_string(),
        other => panic!("{other:?}"),
    };
    let none = refused(b"KZDC", &[]);
    assert_eq!(none, IfcError::Config(ConfigError::NoFeedCode(*b"KZDC")));
    assert_eq!(
        text(none),
        "KZDC HAS NO FLIGHT FEED CODE IN THE CONFIGURATION - LINK NOT STARTED - REPORT TO TECHNICIAN"
    );
    for bad in ["", "ZDCAB", "zdc", "Z C", "ZDC\0"] {
        assert_eq!(
            refused(b"KZDC", &["ZDC", bad]),
            IfcError::Config(ConfigError::BadFeedCode(*b"KZDC")),
            "{bad:?}"
        );
    }
    let twice = |code: &[u8; 4]| IfcError::Config(ConfigError::Twice(*code));
    assert_eq!(refused(b"KZDC", &["ZDC", "ZDC"]), twice(b"ZDC\0"));
    let add = |ifc: &mut Interfacility, name: &[u8; 4], codes: &[&str]| {
        ifc.add_neighbour(Facility::new(*name, codes).expect("a facility"))
    };
    let mut ifc = Interfacility::new(facility(*b"KZMP"), 100, 1);
    // A designator may be the feed's code for the same facility.
    assert_eq!(add(&mut ifc, b"KZDC", &["ZDC", "PCT", "KZDC"]), Ok(0));
    // Ours, a neighbour's, a designator as a code and a code as a designator.
    for (name, codes, code) in [
        (b"KZNY", ["ZNY", "ZMP"], b"ZMP\0"),
        (b"KZNY", ["PCT", "ZNY"], b"PCT\0"),
        (b"KZNY", ["ZNY", "KZDC"], b"KZDC"),
        (b"KZMP", ["ZNY", "N90"], b"KZMP"),
    ] {
        assert_eq!(add(&mut ifc, name, &codes), Err(twice(code)));
    }
    assert_eq!(ifc.neighbour_count(), 1);
    assert_eq!(
        text(twice(b"ZMP\0")),
        "ZMP IS CONFIGURED TWICE AS A FACILITY OR A FLIGHT FEED CODE - LINK NOT STARTED - REPORT TO TECHNICIAN"
    );
    // A facility whose code is not in its designator.
    assert_eq!(add(&mut ifc, b"PAZA", &["ZAN"]), Ok(1));
}

// Two GUFIs that are both there and differ are two flights, however alike they are named.
// REQ: OA-IFC-032
#[test]
fn a_flight_with_another_gufi_is_another_flight_and_not_held_under_another_identity() {
    let mut world = World::pair();
    unbound(&mut world);
    for alike in [true, false] {
        let frame = next_statement(&mut world);
        let frame = changed(&frame, |body| {
            if let Body::Holding { gufi, flight, .. } = body {
                *gufi = 77;
                if !alike {
                    flight.code = 0o7000;
                }
            }
        });
        world.give(THEM, US, &frame);
        let answer = next_of(&mut world, US, THEM, Kind::Holding);
        let Body::Holding { held, .. } = oa_ifc::decode(&answer).expect("ours").body else {
            panic!("a statement")
        };
        assert_eq!(held.holder, Holder::NotHeld, "{alike}");
    }
}

// A statement goes to the bound check of the flight it is about, though a check of a flight not
// bound here has the name it carries and came first.
// REQ: OA-IFC-032
#[test]
fn a_statement_goes_to_the_bound_check_of_the_flight_whatever_name_it_carries() {
    let mut world = World::pair();
    unbound(&mut world);
    // The neighbour has the amended code first: here it is held as another flight.
    stated_as(&mut world, |f| f.code = 0o3000);
    let held = &mut world.sides[US];
    held.ifc
        .bind(&held.flights, key(0), subject(UNITS[US], 0))
        .expect("bound");
    record(&mut world, US, FlightOperation::SetBeacon { code: 0o3000 });
    let from = world.now_ms;
    while world.now_ms < from + 60_000 {
        let frame = next_statement(&mut world);
        let frame = changed(&frame, |body| {
            if let Body::Holding { gufi, flight, .. } = body {
                *gufi = 0;
                flight.code = 0o3000;
            }
        });
        world.give(THEM, US, &frame);
    }
    for side in &world.sides {
        assert!(side.told.is_empty(), "{:?}", side.told);
    }
}
