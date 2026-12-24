//! What the point-out book refuses, and requests cancelled before they came (OA-IFC-030,
//! OA-IFC-031).

use super::*;

// A decision acknowledged after the book's time for the point-out has passed is refused by the
// book, and our controller, who made it, is told.
// REQ: OA-IFC-030
#[test]
fn a_decision_the_point_out_book_refuses_is_told_to_the_controller_who_made_it() {
    let mut world = World::pair();
    point_out(&mut world);
    world.deliver_all();
    world.pass(56);
    let now = world.now_ns();
    let side = &mut world.sides[THEM];
    side.ifc
        .decide_point_out(0, now, key(0), true, &mut side.flights)
        .expect("approved");
    world.pump();
    let approve = next_of(&mut world, THEM, US, Kind::PointOutApprove);
    world.give(THEM, US, &approve);
    let ack = next_of(&mut world, US, THEM, Kind::Ack);
    world.now_ms += 5_000;
    world.give(US, THEM, &ack);
    assert_eq!(open_point_outs(&world), [0, 1]);
    assert_eq!(count(&world, THEM, "NOT ENTERED IN THE TABLE"), 1);
}

// The number of a request cancelled before it came is refused while that request may still come,
// and is another request's after.
// REQ: OA-IFC-031
#[test]
fn the_number_of_a_cancelled_point_out_is_refused_only_while_its_request_may_still_come() {
    for (seconds, open) in [(16, 0), (19, 1)] {
        let mut world = World::pair();
        point_out(&mut world);
        let request = next_of(&mut world, US, THEM, Kind::PointOutRequest);
        let now = world.now_ns();
        let side = &mut world.sides[US];
        side.ifc
            .cancel_point_out(0, now, key(0), &mut side.flights)
            .expect("cancelled");
        world.pump();
        let lost = |m: &Message| m.body.kind() == Kind::PointOutRequest;
        world.deliver_but(lost);
        world.pass_but(seconds, lost);
        world.give(US, THEM, &request);
        assert_eq!(open_point_outs(&world), [0, open], "{seconds}");
    }
}
