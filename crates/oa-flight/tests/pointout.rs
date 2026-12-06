//! Point-out between positions: every transition, every refusal with its exact message, the
//! timeout edge and the bounds of the book.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_flight::*;

const A: [u8; 8] = *b"SECTOR1\0";
const B: [u8; 8] = *b"SECTOR2\0";
const C: [u8; 8] = *b"SECTOR3\0";
const NONE: [u8; 8] = [0; 8];

fn flight(n: u128) -> PoSubject {
    PoSubject {
        gufi: n,
        address: 0xAB_C100 + n as u32,
        centre: *b"ZAU\0",
        plan_id: [n as u8; 12],
    }
}

// REQ: OA-FLT-068
#[test]
fn a_request_opens_one_point_out_and_says_what_it_did() {
    let mut book = po_new();
    let done = po_request(&mut book, flight(1), A, B, 5_000).unwrap();
    assert_eq!(
        done,
        PoTransition {
            event: PoEvent::Request,
            before: PoState::None,
            after: PoState::Open,
            subject: flight(1),
            from: A,
            to: B,
            requested_ms: 5_000,
            at_ms: 5_000,
        }
    );
    assert_eq!(po_len(&book), 1);
    let open: Vec<_> = po_open(&book).copied().collect();
    assert_eq!(
        open,
        [PointOut {
            subject: flight(1),
            from: A,
            to: B,
            requested_ms: 5_000,
            state: PoState::Open,
        }]
    );
    assert!(po_check(&book));
}

// REQ: OA-FLT-068
#[test]
fn approve_and_refuse_end_the_request_for_the_receiving_position_only() {
    for (event, after) in [
        (PoEvent::Approve, PoState::Approved),
        (PoEvent::Refuse, PoState::Refused),
    ] {
        let mut book = po_new();
        po_request(&mut book, flight(1), A, B, 1_000).unwrap();
        let act = |book: &mut PointOutBook, who: &[u8; 8]| match event {
            PoEvent::Approve => po_approve(book, &flight(1), who, 2_000),
            _ => po_refuse(book, &flight(1), who, 2_000),
        };
        // The requesting position, a third position and the wrong flight have nothing to answer.
        assert_eq!(act(&mut book, &A), Err(PoRefusal::NoneOpen));
        assert_eq!(act(&mut book, &C), Err(PoRefusal::NoneOpen));
        assert_eq!(po_len(&book), 1);
        let done = act(&mut book, &B).unwrap();
        assert_eq!(
            done,
            PoTransition {
                event,
                before: PoState::Open,
                after,
                subject: flight(1),
                from: A,
                to: B,
                requested_ms: 1_000,
                at_ms: 2_000,
            }
        );
        assert_eq!(po_len(&book), 0);
        assert_eq!(act(&mut book, &B), Err(PoRefusal::NoneOpen));
        assert!(po_check(&book));
    }
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    assert_eq!(
        po_approve(&mut book, &flight(2), &B, 2_000),
        Err(PoRefusal::NoneOpen)
    );
}

// REQ: OA-FLT-068
#[test]
fn cancel_ends_the_request_for_the_requesting_position_only() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    assert_eq!(
        po_cancel(&mut book, &flight(1), &B, &B, 2_000),
        Err(PoRefusal::NoneOpen)
    );
    assert_eq!(
        po_cancel(&mut book, &flight(1), &A, &C, 2_000),
        Err(PoRefusal::NoneOpen)
    );
    assert_eq!(po_len(&book), 1);
    let done = po_cancel(&mut book, &flight(1), &A, &B, 2_000).unwrap();
    assert_eq!(
        (done.event, done.before, done.after, done.from, done.to),
        (PoEvent::Cancel, PoState::Open, PoState::Cancelled, A, B)
    );
    assert_eq!((done.requested_ms, done.at_ms), (1_000, 2_000));
    assert_eq!(po_len(&book), 0);
}

// REQ: OA-FLT-068
#[test]
fn one_open_point_out_per_flight_per_receiving_position() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    assert_eq!(
        po_request(&mut book, flight(1), A, B, 1_001),
        Err(PoRefusal::AlreadyOpen)
    );
    // Whoever asks: the pair is the flight and the receiving position.
    assert_eq!(
        po_request(&mut book, flight(1), C, B, 1_001),
        Err(PoRefusal::AlreadyOpen)
    );
    assert_eq!(po_len(&book), 1);
    // Another position, another flight: both are open at once.
    po_request(&mut book, flight(1), A, C, 1_002).unwrap();
    po_request(&mut book, flight(2), A, B, 1_003).unwrap();
    assert_eq!(po_len(&book), 3);
    assert!(po_check(&book));
    // Once ended, the pair is free again.
    po_refuse(&mut book, &flight(1), &B, 1_004).unwrap();
    po_request(&mut book, flight(1), A, B, 1_005).unwrap();
    // The flight is told apart in full: any one field makes another flight.
    let mut other = flight(1);
    other.plan_id[11] ^= 1;
    po_request(&mut book, other, A, B, 1_006).unwrap();
    other = flight(1);
    other.centre = *b"ZME\0";
    po_request(&mut book, other, A, B, 1_007).unwrap();
    other = flight(1);
    other.address += 1;
    po_request(&mut book, other, A, B, 1_008).unwrap();
    other = flight(1);
    other.gufi += 1;
    po_request(&mut book, other, A, B, 1_009).unwrap();
    assert_eq!(po_len(&book), 7);
}

// REQ: OA-FLT-068
#[test]
fn refused_requests_say_why_in_exact_words_and_change_nothing() {
    let mut book = po_new();
    for (from, to, now, why, text) in [
        (
            A,
            A,
            1,
            PoRefusal::BadPosition,
            "INVALID POINT-OUT POSITION",
        ),
        (
            NONE,
            B,
            1,
            PoRefusal::BadPosition,
            "INVALID POINT-OUT POSITION",
        ),
        (
            A,
            NONE,
            1,
            PoRefusal::BadPosition,
            "INVALID POINT-OUT POSITION",
        ),
        (
            A,
            B,
            -1,
            PoRefusal::BadTime,
            "POINT-OUT TIME BEFORE THE EPOCH",
        ),
    ] {
        let err = po_request(&mut book, flight(1), from, to, now).unwrap_err();
        assert_eq!(err, why);
        assert_eq!(err.message(), text);
        assert_eq!(book, po_new());
    }
    po_request(&mut book, flight(1), A, B, 0).unwrap();
    let again = po_request(&mut book, flight(1), A, B, 1).unwrap_err();
    assert_eq!(again.message(), "POINT-OUT ALREADY OPEN TO THAT POSITION");
    let none = po_approve(&mut book, &flight(9), &B, 1).unwrap_err();
    assert_eq!(none.message(), "NO POINT-OUT FOR THIS FLIGHT AND POSITION");
    assert_eq!(PoRefusal::BookFull.message(), "POINT-OUT CAPACITY REACHED");
    assert_eq!(PoRefusal::TimedOut.message(), "POINT-OUT TIMED OUT");
    assert_eq!(po_len(&book), 1);
}

// REQ: OA-FLT-069
#[test]
fn the_timeout_edge_is_exact() {
    assert_eq!(PO_TIMEOUT_MS, 60_000);
    let edge = 10_000 + PO_TIMEOUT_MS;
    for (event, act) in [
        (PoEvent::Approve, 0),
        (PoEvent::Refuse, 1),
        (PoEvent::Cancel, 2),
    ] {
        let run = |at: i64| {
            let mut book = po_new();
            po_request(&mut book, flight(1), A, B, 10_000).unwrap();
            let r = match act {
                0 => po_approve(&mut book, &flight(1), &B, at),
                1 => po_refuse(&mut book, &flight(1), &B, at),
                _ => po_cancel(&mut book, &flight(1), &A, &B, at),
            };
            (r.map(|t| t.event), po_len(&book))
        };
        assert_eq!(run(edge - 1), (Ok(event), 0), "{event:?} one ms before");
        assert_eq!(run(edge), (Err(PoRefusal::TimedOut), 1), "{event:?} at");
        assert_eq!(
            run(edge + 1),
            (Err(PoRefusal::TimedOut), 1),
            "{event:?} after"
        );
    }
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 10_000).unwrap();
    assert_eq!(po_next_expired(&mut book, edge - 1), None);
    assert_eq!(po_len(&book), 1);
    let done = po_next_expired(&mut book, edge).unwrap();
    assert_eq!(
        done,
        PoTransition {
            event: PoEvent::Expire,
            before: PoState::Open,
            after: PoState::Expired,
            subject: flight(1),
            from: A,
            to: B,
            requested_ms: 10_000,
            at_ms: edge,
        }
    );
    assert_eq!(po_len(&book), 0);
    assert_eq!(po_next_expired(&mut book, edge + 1_000), None);
    // The slot is free: the pair can be asked again.
    po_request(&mut book, flight(1), A, B, edge).unwrap();
}

// REQ: OA-FLT-069
#[test]
fn expiry_takes_the_old_ones_in_slot_order_and_a_clock_before_the_request_expires_nothing() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    po_request(&mut book, flight(2), A, B, 30_000).unwrap();
    po_request(&mut book, flight(3), A, C, 1_000).unwrap();
    assert_eq!(po_next_expired(&mut book, 0), None);
    assert_eq!(po_next_expired(&mut book, i64::MIN), None);
    let now = 1_000 + PO_TIMEOUT_MS;
    assert_eq!(po_next_expired(&mut book, now).unwrap().subject, flight(1));
    assert_eq!(po_next_expired(&mut book, now).unwrap().subject, flight(3));
    assert_eq!(po_next_expired(&mut book, now), None);
    assert_eq!(po_len(&book), 1);
    assert!(po_check(&book));
    // A time at the far end does not overflow.
    assert_eq!(
        po_next_expired(&mut book, i64::MAX).unwrap().subject,
        flight(2)
    );
}

// REQ: OA-FLT-070
#[test]
fn the_book_is_full_at_its_capacity_and_refuses_without_dropping() {
    let mut book = po_new();
    for n in 0..PO_CAPACITY {
        po_request(&mut book, flight(n as u128 + 1), A, B, 0).unwrap();
    }
    assert_eq!(po_len(&book), PO_CAPACITY);
    let before = book.clone();
    assert_eq!(
        po_request(&mut book, flight(999), A, B, 0),
        Err(PoRefusal::BookFull)
    );
    assert_eq!(book, before);
    // Ending one frees exactly one slot.
    po_approve(&mut book, &flight(5), &B, 1).unwrap();
    po_request(&mut book, flight(999), A, B, 2).unwrap();
    assert_eq!(po_len(&book), PO_CAPACITY);
    assert_eq!(
        po_request(&mut book, flight(1000), A, B, 2),
        Err(PoRefusal::BookFull)
    );
    assert!(po_check(&book));
}

// REQ: OA-FLT-070
#[test]
fn a_point_out_never_touches_the_flight_table() {
    let mut table = flights_new(&FlightConfig {
        capacity: 8,
        lag_floor_ms: 60_000,
        max_future_ms: 5_000,
        refusal_log: 8,
        conflict_log: 8,
        removal_log: 8,
    })
    .unwrap();
    let key = key_gufi(1);
    let mut op = op_new(OP_SET_PLAN, key, *b"ZAU\0", 1_000, 62_000, 1);
    op.state = ST_ACTIVE;
    assert_eq!(flights_apply(&mut table, &op), Outcome::Applied);
    let digest = flights_digest(&table);
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 70_000).unwrap();
    po_approve(&mut book, &flight(1), &B, 71_000).unwrap();
    assert_eq!(flights_digest(&table), digest);
}
