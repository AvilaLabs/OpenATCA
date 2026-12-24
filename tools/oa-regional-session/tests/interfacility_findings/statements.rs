//! The count of the statements, and whose mark an agreement takes off (OA-IFC-032).

use super::*;
use std::cell::RefCell;

// Each neighbour's statements are counted by themselves.
// REQ: OA-IFC-032
#[test]
fn the_statements_to_a_neighbour_are_counted_apart_from_those_to_another() {
    let mut world = World::new(3, 1);
    let counts = RefCell::new([Vec::new(), Vec::new()]);
    world.pass_but(35, |m| {
        if let Body::Holding { count, .. } = m.body {
            for (peer, seen) in [THEM, OTHER]
                .into_iter()
                .zip(counts.borrow_mut().iter_mut())
            {
                if m.header.from == UNITS[US] && m.header.to == UNITS[peer] {
                    seen.push(count);
                }
            }
        }
        false
    });
    for seen in counts.into_inner() {
        assert!(seen.len() >= 3, "{seen:?}");
        assert!(seen.windows(2).all(|w| w[1] == w[0] + 1), "{seen:?}");
    }
}

// The count begins again after its last number, and the statement that follows is still the later.
// REQ: OA-IFC-032
#[test]
fn a_statement_after_the_last_number_of_the_count_is_later_than_the_one_before() {
    let mut world = World::pair();
    for (number, holder) in [
        (0x7fff_fff0, UNITS[US]),
        (0xffff_ffe0, UNITS[US]),
        (3, UNITS[THEM]),
    ] {
        let frame = next_statement(&mut world);
        let frame = changed(&frame, |body| {
            if let Body::Holding { count, held, .. } = body {
                *count = number;
                held.holder = Holder::Unit(holder);
            }
        });
        world.give(THEM, US, &frame);
    }
    world.pass_but(60, |m| {
        m.header.from == UNITS[THEM] && m.body.kind() == Kind::Holding
    });
    assert!(
        world.told(US, "CHECK AB000: KZDC SAYS KZDC HAS IT; HERE KZMP HAS IT"),
        "{:?}",
        world.sides[US].told
    );
}

// A handoff a source of the table has put in doubt stays so when the neighbour comes to agree.
// REQ: OA-IFC-032
#[test]
fn a_neighbour_that_agrees_does_not_take_off_a_mark_a_source_set() {
    let mut world = World::pair();
    let doubt = FlightOperation::DoubtByKey {
        key: key(0),
        mask: oa_flight::DOUBT_HANDOFF,
        stands: true,
    };
    record(&mut world, US, doubt);
    let theirs = unit8(UNITS[THEM], *b"11");
    taken_by(&mut world, THEM, theirs);
    world.pass(45);
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    taken_from(&mut world, THEM, theirs, unit8(UNITS[US], *b"07"));
    world.pass(120);
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    assert!(world.handoff(US, 0).1);
}
