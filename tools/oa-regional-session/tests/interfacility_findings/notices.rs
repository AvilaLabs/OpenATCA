//! The tellings of the standing check when there is not room for all of them at once (OA-IFC-031,
//! OA-IFC-032).

use super::*;
use oa_regional_session::interfacility::MAX_NEIGHBOURS;

/// A neighbour's share of the notices among the most neighbours.
const SHARE: usize = MAX_NOTICES / MAX_NEIGHBOURS;

/// Our facility and one neighbour, the other places among ours taken by facilities never heard.
fn crowd(flights: usize) -> World {
    let mut world = World::new(2, flights);
    for place in (b'A'..).take(MAX_NEIGHBOURS - 1) {
        let silent = facility([b'C', b'Z', b'Q', place]);
        world.sides[US].ifc.add_neighbour(silent).expect("room");
    }
    world
}

/// The neighbour's flight feed gives it the flights, which are ours in our table.
fn taken_there(world: &mut World, flights: std::ops::Range<usize>) {
    let theirs = FlightOperation::SetOwnerFromFeed {
        unit_code: *b"ZDC\0",
        sector_code: *b"42\0\0",
    };
    for f in flights {
        let sequence = world.now_ms as u64 + 1;
        world.now_ms += 2;
        let row = event(UNITS[THEM], f, sequence, theirs);
        let outcome = flight_apply_event(&mut world.sides[THEM].flights, &row).expect("in order");
        assert_eq!(outcome.adapter_refusal, None);
    }
}

/// The flight a telling of the check names.
fn named(text: &str) -> usize {
    let number = text.strip_prefix("CHECK AB").and_then(|t| t.get(..3));
    number.expect(text).parse().expect(text)
}

// Sixty-four flights differ, sixteen of them ten seconds after the others: all are marked when their
// time has come, and named in the order in which it came, a share of the notices in a second. None
// is lost, and each is named again in its turn a minute later.
// REQ: OA-IFC-032
#[test]
fn every_flight_that_differs_is_named_the_longest_untold_first() {
    let mut world = crowd(64);
    // Every flight is stated now and ten seconds on, so the late ones are last agreed ten seconds later.
    world.pass(1);
    taken_there(&mut world, 16..64);
    world.pass(10);
    taken_there(&mut world, 0..16);
    let mut told = Vec::new();
    let mut all_named_s = None;
    for second in 11..=120 {
        world.pass(1);
        let texts = std::mem::take(&mut world.sides[US].told);
        assert!(texts.len() <= SHARE, "{texts:?}");
        if told.is_empty() && !texts.is_empty() {
            for f in 16..64 {
                assert!(world.handoff(US, f).1, "{f}");
            }
        }
        told.extend(texts.iter().map(|t| named(t)));
        if told.len() >= 64 {
            all_named_s.get_or_insert(second);
        }
    }
    println!("all named {all_named_s:?} s after the first differed");
    let order: Vec<usize> = (16..64).chain(0..16).collect();
    assert_eq!(told, [order.clone(), order].concat());
    assert!(
        all_named_s.is_some_and(|s| s <= 38 + 64 / SHARE),
        "{all_named_s:?}"
    );
    assert_eq!(world.sides[US].ifc.counters.notices_dropped, 0);
}

// A notice of another kind takes the place of a telling not yet taken. That is not lost: the flight
// is named again as soon as there is room.
// REQ: OA-IFC-031, OA-IFC-032
#[test]
fn a_telling_pushed_out_before_it_was_taken_is_made_again() {
    let mut world = crowd(65);
    taken_there(&mut world, 0..SHARE);
    world.pass(36);
    assert!(world.sides[US].told.is_empty());
    let tick = |world: &mut World| {
        world.now_ms += 1_000;
        let now = world.now_ns();
        let side = &mut world.sides[US];
        side.ifc.tick(now, &mut side.flights);
    };
    for _ in 0..3 {
        tick(&mut world);
    }
    let side = &mut world.sides[US];
    assert_eq!(side.ifc.pending_notices().len(), SHARE);
    let more = side
        .ifc
        .bind(&side.flights, key(64), subject(UNITS[US], 64));
    assert_eq!(more, Err(IfcError::TableFull));
    let taken = side.ifc.take_notices();
    let (tellings, others) = taken.split_at(SHARE - 1);
    let flights: Vec<usize> = tellings.iter().map(|n| named(&n.text)).collect();
    assert_eq!(flights, [1, 2, 3]);
    assert!(matches!(others, [n] if !n.text.starts_with("CHECK")));
    tick(&mut world);
    let again = world.sides[US].ifc.take_notices();
    assert!(
        matches!(&again[..], [n] if named(&n.text) == 0),
        "{again:?}"
    );
    assert_eq!(world.sides[US].ifc.counters.notices_dropped, 0);
}

// A flight was told of, and the link was lost and came back with no word of the flight. The minute
// since the telling is over at once, but the neighbour has its 38 seconds on the new connection.
// REQ: OA-IFC-032
#[test]
fn a_neighbour_silent_on_a_new_connection_has_its_time_before_it_is_told_of_again() {
    let mut world = World::pair();
    taken_there(&mut world, 0..1);
    world.pass(40);
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    let between = [(US, THEM), (THEM, US)];
    for (from, to) in between {
        world.cut[from][to] = true;
    }
    world.pass(40);
    for (from, to) in between {
        world.cut[from][to] = false;
    }
    let statement = |m: &Message| matches!(m.body, Body::Holding { .. });
    world.pass_but(30, statement);
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    world.pass_but(20, statement);
    assert_eq!(count(&world, US, "CHECK AB000"), 2);
    assert!(
        world.told(US, "NO WORD FROM KZDC"),
        "{:?}",
        world.sides[US].told
    );
}
