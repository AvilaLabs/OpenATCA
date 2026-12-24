//! What counts as a neighbour's silence (OA-IFC-032): a clock that steps, calls that come late, and a
//! check that is bound or made again.

use super::ended::alone;
use super::*;

const CHECK: &str = "CHECK AB000";

fn told(world: &World) -> [usize; 2] {
    [US, THEM].map(|side| count(world, side, CHECK))
}

/// The neighbour's sources give the flight to the neighbour, on its own table only.
fn differs(world: &mut World) {
    let theirs = FlightOperation::SetOwnerFromFeed {
        unit_code: *b"ZDC\0",
        sector_code: *b"42\0\0",
    };
    record(world, THEM, theirs);
}

// The clock of one side alone steps forward by more than the check waits: nobody was silent.
// REQ: OA-IFC-032
#[test]
fn a_clock_that_steps_forward_on_one_side_tells_of_nothing() {
    for side in [US, THEM] {
        let mut world = World::pair();
        world.pass(20);
        world.ahead_ms[side] = 60_000;
        world.pass(60);
        assert_eq!(told(&world), [0, 0], "{side}");
    }
}

// Neither side is called for longer than the check waits, and then as before.
// REQ: OA-IFC-032
#[test]
fn calls_that_come_late_tell_of_nothing() {
    let mut world = World::pair();
    world.pass(20);
    world.now_ms += 45_000;
    world.pass(60);
    assert_eq!(told(&world), [0, 0]);
}

// A difference is told in its time though the clock steps while it runs, neither at once nor from
// the start again.
// REQ: OA-IFC-032
#[test]
fn a_difference_is_told_in_its_time_though_the_clock_steps() {
    let mut world = World::pair();
    world.pass(20);
    differs(&mut world);
    world.pass(10);
    world.ahead_ms = [60_000; 3];
    world.pass(5);
    assert_eq!(told(&world), [0, 0]);
    world.pass(20);
    assert_eq!(told(&world), [1, 1]);
}

// Called only every 15 seconds, the check still tells of a neighbour whose statements are all lost.
// REQ: OA-IFC-032
#[test]
fn a_silence_is_told_though_every_call_comes_late() {
    let mut world = World::pair();
    world.pass(20);
    for _ in 0..6 {
        world.now_ms += 14_000;
        world.pass_but(1, |m| matches!(m.body, Body::Holding { .. }));
    }
    assert_eq!(told(&world), [1, 1]);
}

// The neighbour binds the flight while the two differ: it is told as soon as if it had not.
// REQ: OA-IFC-032
#[test]
fn binding_a_flight_does_not_start_its_time_again() {
    let mut world = alone(1);
    differs(&mut world);
    world.pass(25);
    assert_eq!(told(&world), [0, 0]);
    let side = &mut world.sides[THEM];
    side.ifc
        .bind(&side.flights, key(0), subject(UNITS[THEM], 0))
        .expect("bound");
    world.pass(15);
    assert_eq!(told(&world), [1, 1]);
}

// The link is closed for longer than a check is kept, while the two differ: when it is back both
// sides go on from when they last agreed, the one that has not bound the flight too.
// REQ: OA-IFC-032
#[test]
fn a_difference_from_before_the_link_was_lost_is_told_when_it_is_back() {
    let mut world = alone(1);
    differs(&mut world);
    world.pass(11);
    let now = world.now_ns();
    let side = &mut world.sides[THEM];
    side.ifc.close(0, now, &mut side.flights).expect("closed");
    world.pump();
    world.pass(45);
    assert_eq!(told(&world), [0, 0]);
    let now = world.now_ns();
    world.sides[THEM].ifc.open(0, now).expect("open");
    for _ in 0..60 {
        if told(&world)[US] == 0 {
            world.pass(1);
        }
    }
    world.pass(2);
    assert_eq!(told(&world), [1, 1]);
}
