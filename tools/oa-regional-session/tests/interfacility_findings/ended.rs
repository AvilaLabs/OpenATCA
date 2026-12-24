//! A flight that ends here while the neighbour, which does not have it bound, holds it still
//! (OA-IFC-032).

use super::*;

/// Our facility and one neighbour, whose bridge started with no flight bound.
pub(super) fn alone(flights: usize) -> World {
    let mut world = World::new(2, flights);
    starts_unbound(&mut world, 2);
    world.pass(20);
    for side in &mut world.sides {
        side.told.clear();
    }
    world
}

/// The neighbour's bridge starts again with no flight bound.
fn starts_unbound(world: &mut World, start: u32) {
    let table = table(UNITS[THEM], 0);
    world.sides[THEM].ifc = started(THEM, 2, &table, 0, start).ifc;
    let now = world.now_ns();
    world.sides[THEM].ifc.open(0, now).expect("open");
}

fn ends(world: &mut World, flight: usize) {
    let sequence = world.now_ms as u64 + 1;
    world.now_ms += 2;
    let row = event(UNITS[US], flight, sequence, FlightOperation::Cancel);
    let outcome = flight_apply_event(&mut world.sides[US].flights, &row).expect("in order");
    assert_eq!(outcome.adapter_refusal, None);
}

/// The statements we make from now on in so many seconds.
fn stated(world: &mut World, seconds: usize) -> usize {
    let made = std::cell::Cell::new(0);
    for _ in 0..seconds {
        world.pass_but(1, |m| {
            let ours = m.header.reference.is_none();
            made.set(made.get() + usize::from(ours && matches!(m.body, Body::Holding { .. })));
            false
        });
    }
    made.get()
}

// The neighbour's table still says that we have the flight: both controllers are told, each once in
// a minute, till the neighbour's record ends too; then nothing more is said of it.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_here_and_is_ours_there_is_told_on_both_sides() {
    let mut world = alone(1);
    ends(&mut world, 0);
    world.pass(50);
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 1, "{side}");
    }
    assert!(world.handoff(THEM, 0).1);
    record(&mut world, THEM, FlightOperation::Cancel);
    world.pass(50);
    assert_eq!(stated(&mut world, 30), 0);
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 1, "{side}");
    }
}

// The neighbour's table gives the flight to itself: it agrees with the first word that we do not
// hold it, and we say no more.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_here_is_stated_till_the_neighbour_has_agreed() {
    let mut world = alone(1);
    let theirs = FlightOperation::SetOwnerFromFeed {
        unit_code: *b"ZDC\0",
        sector_code: *b"42\0\0",
    };
    for side in [US, THEM] {
        record(&mut world, side, theirs);
    }
    world.pass(20);
    // Lost, then heard.
    ends(&mut world, 0);
    world.pass_but(15, |m| matches!(m.body, Body::Holding { .. }));
    assert!(stated(&mut world, 10) > 0);
    assert_eq!(stated(&mut world, 60), 0);
    for side in [US, THEM] {
        assert!(
            world.sides[side].told.is_empty(),
            "{:?}",
            world.sides[side].told
        );
    }
}

// The two differ when the flight ends here, and the neighbour's source sets that right in time: the
// neighbour hears our next statement, and nobody is told.
// REQ: OA-IFC-032
#[test]
fn a_difference_over_an_ended_flight_that_is_settled_in_time_is_not_told() {
    let mut world = alone(1);
    ends(&mut world, 0);
    world.pass(15);
    let theirs = FlightOperation::SetOwnerFromFeed {
        unit_code: *b"ZDC\0",
        sector_code: *b"42\0\0",
    };
    record(&mut world, THEM, theirs);
    world.pass(60);
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 0, "{side}");
    }
}

// The neighbour has the flight bound too, and does not answer: its own statement agrees, and we say
// no more. What is still stated of it is the neighbour's.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_here_is_stated_till_the_neighbour_states_what_agrees() {
    let mut world = World::pair();
    for side in [US, THEM] {
        let theirs = FlightOperation::SetOwnerFromFeed {
            unit_code: *b"ZDC\0",
            sector_code: *b"42\0\0",
        };
        record(&mut world, side, theirs);
    }
    ends(&mut world, 0);
    world.pass(20);
    assert_eq!(stated(&mut world, 30), 3);
}

// Our clock stepped back, so the neighbour's time is up first: it tells its controller, states the
// flight, and starts again. That it stated the flight is no reason for us to be done with it.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_here_is_told_though_the_neighbour_told_first_and_started_again() {
    let mut world = World::pair();
    world.pass(40);
    world.now_ms -= 30_000;
    starts_unbound(&mut world, 2);
    ends(&mut world, 0);
    world.pass(45);
    let told = [US, THEM].map(|side| count(&world, side, "CHECK AB000"));
    assert_eq!(told, [0, 1]);
    starts_unbound(&mut world, 3);
    world.pass(60);
    let told = [US, THEM].map(|side| count(&world, side, "CHECK AB000"));
    assert_eq!(told, [1, 2]);
}

// The neighbour's sources give us the flight, and it ends here, while an answer from before both is
// still on the way. That answer agrees that we do not hold it, and comes after our word that it has
// ended is lost: it must not be taken for the answer to that word.
// REQ: OA-IFC-032
#[test]
fn an_answer_from_before_a_flight_ended_does_not_end_its_check() {
    let mut world = alone(1);
    let fed = |unit_code: &[u8; 4]| FlightOperation::SetOwnerFromFeed {
        unit_code: *unit_code,
        sector_code: *b"42\0\0",
    };
    for side in [US, THEM] {
        record(&mut world, side, fed(b"ZDC\0"));
    }
    // We state the change, and the answer, which agrees, is held on the way.
    let held = std::cell::Cell::new(None);
    let late = |m: &Message| {
        let answer = m.header.reference.is_some() && matches!(m.body, Body::Holding { .. });
        if answer {
            held.set(Some(*m));
        }
        answer
    };
    world.pass_but(1, late);
    let mut answer = [0; oa_ifc::WIRE_MAX];
    let n = oa_ifc::encode(&held.get().expect("an answer"), &mut answer).expect("still valid");
    record(&mut world, THEM, fed(b"ZMP\0"));
    ends(&mut world, 0);
    world.pass_but(1, |m| matches!(m.body, Body::Holding { .. }));
    world.give(THEM, US, &answer[..n]);
    world.pass(60);
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 1, "{side}");
    }
}

// The flight takes another callsign while the neighbour, which has it not bound, holds it in doubt: the
// doubt is of the same flight, told under its new name, and ends when the two agree.
// REQ: OA-IFC-032
#[test]
fn a_doubt_about_a_flight_not_bound_ends_though_the_flight_was_amended() {
    let mut world = alone(1);
    let fed = |unit_code: &[u8; 4]| FlightOperation::SetOwnerFromFeed {
        unit_code: *unit_code,
        sector_code: *b"42\0\0",
    };
    record(&mut world, THEM, fed(b"ZDC\0"));
    world.pass(50);
    assert!(world.handoff(THEM, 0).1);
    let renamed = FlightOperation::SetIdentity {
        callsign: *b"XY999\0\0\0",
        departure: *b"KMSP\0\0\0\0\0\0\0\0",
        arrival: *b"KBWI\0\0\0\0\0\0\0\0",
    };
    record(&mut world, US, renamed);
    let side = &mut world.sides[US];
    side.ifc
        .bind(&side.flights, key(0), subject(UNITS[US], 0))
        .expect("bound");
    world.pass(60);
    assert_eq!(count(&world, THEM, "CHECK XY999"), 1);
    record(&mut world, THEM, fed(b"ZMP\0"));
    world.pass(30);
    for side in [US, THEM] {
        assert!(!world.handoff(side, 0).1, "{side}");
    }
    // We state it, and nobody else.
    assert_eq!(stated(&mut world, 30), 3);
}

// A flight ends while the link is down: the neighbour hears of it when the link is back.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_while_the_link_was_down_is_stated_when_it_is_back() {
    let mut world = alone(1);
    let between = [(US, THEM), (THEM, US)];
    for (from, to) in between {
        world.cut[from][to] = true;
    }
    world.pass(30);
    ends(&mut world, 0);
    world.pass(60);
    for (from, to) in between {
        world.cut[from][to] = false;
    }
    world.pass(60);
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 1, "{side}");
    }
}

// A neighbour that never states anything is told of once when a flight has ended. What we state goes
// on, for its word may have been lost.
// REQ: OA-IFC-032
#[test]
fn a_flight_that_ended_here_is_told_once_with_a_neighbour_that_never_spoke_of_it() {
    let mut world = World::pair();
    let ours = std::cell::Cell::new(0);
    let silent = |m: &Message| {
        let Body::Holding { held, .. } = m.body else {
            return false;
        };
        ours.set(ours.get() + usize::from(held.holder == Holder::NotHeld));
        true
    };
    world.pass_but(45, silent);
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    ends(&mut world, 0);
    world.pass_but(60, silent);
    assert_eq!(count(&world, US, "CHECK AB000"), 2);
    world.pass_but(130, silent);
    assert_eq!(count(&world, US, "CHECK AB000"), 2);
    let before = ours.get();
    world.pass_but(10, silent);
    assert_eq!(ours.get(), before + 1);
}

// The ended flights kept for a link that is down have a bound: past it the oldest goes and is told.
// REQ: OA-IFC-032
#[test]
fn past_the_room_for_ended_flights_the_oldest_is_told_and_dropped() {
    let mut world = World::new(2, 65);
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.pass(30);
    for f in 0..64 {
        ends(&mut world, f);
    }
    world.pass(1);
    let words = "AB000";
    let before = count(&world, US, words);
    let side = &mut world.sides[US];
    side.ifc
        .bind(&side.flights, key(64), subject(UNITS[US], 64))
        .expect("room");
    ends(&mut world, 64);
    world.pass(1);
    assert_eq!(count(&world, US, words), before + 1);
}
