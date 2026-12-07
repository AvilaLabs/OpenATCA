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
            handoff: 0,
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

fn ground(n: u128, basis: PoBasis) -> PoGround {
    PoGround {
        gufi: n,
        centre: *b"ZAU\0",
        basis,
        no_view: false,
    }
}

fn basis_of(n: u128) -> PoBasis {
    let s = flight(n);
    PoBasis {
        owner: A,
        handoff: 0,
        plan_id: s.plan_id,
        address: s.address,
    }
}

// REQ: OA-FLT-071
#[test]
fn each_change_of_the_flight_ends_its_point_out_with_its_own_reason() {
    type Change = fn(&mut PoBasis);
    let cases: [(Change, PoEnd); 5] = [
        (|b| b.owner = B, PoEnd::OwnerChanged),
        (|b| b.handoff = 2, PoEnd::HandedOff),
        (|b| b.plan_id = [9; 12], PoEnd::PlanReplaced),
        (|b| b.address += 1, PoEnd::PlanReplaced),
        (|_| (), PoEnd::OwnerChanged),
    ];
    for (n, (change, why)) in cases.into_iter().enumerate() {
        let mut book = po_new();
        po_request_during(&mut book, flight(1), A, B, 0, 1_000).unwrap();
        let mut now = basis_of(1);
        change(&mut now);
        let entry = *po_open(&book).next().unwrap();
        if n == 4 {
            // Nothing changed: nothing ends.
            assert_eq!(po_stale_reason(&entry, Some(&now)), None);
            assert!(po_next_stale(&mut book, 2_000, &[ground(1, now)]).is_none());
            assert_eq!(po_len(&book), 1);
            continue;
        }
        assert_eq!(po_stale_reason(&entry, Some(&now)), Some(why), "case {n}");
        let (done, got) = po_next_stale(&mut book, 2_000, &[ground(1, now)]).unwrap();
        assert_eq!(got, why);
        assert_eq!(
            done,
            PoTransition {
                event: PoEvent::End,
                before: PoState::Open,
                after: PoState::Ended,
                subject: flight(1),
                from: A,
                to: B,
                requested_ms: 1_000,
                at_ms: 2_000,
            }
        );
        assert_eq!(po_len(&book), 0);
        assert!(po_check(&book));
    }
}

// REQ: OA-FLT-071
#[test]
fn a_flight_that_is_gone_ends_its_point_out_and_the_reasons_read_in_words() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    let entry = *po_open(&book).next().unwrap();
    assert_eq!(po_stale_reason(&entry, None), Some(PoEnd::FlightDropped));
    let (_, why) = po_next_stale(&mut book, 1_500, &[]).unwrap();
    assert_eq!(why, PoEnd::FlightDropped);
    assert_eq!(po_len(&book), 0);
    assert_eq!(PoEnd::OwnerChanged.text(), "OWNER CHANGED");
    assert_eq!(PoEnd::HandedOff.text(), "HANDED OFF");
    assert_eq!(PoEnd::PlanReplaced.text(), "PLAN REPLACED");
    assert_eq!(PoEnd::FlightDropped.text(), "FLIGHT DROPPED");
    assert_eq!(PoEnd::NoView.text(), "NO VIEW AT THIS CENTRE");
}

// Derivation: a ground that says the flight is in the table with no view for the centre ends the
// point-out as NoView, not as FlightDropped, even when its (unread) basis is otherwise unchanged;
// the same flight with a view and the same basis ends nothing.
// REQ: OA-FLT-071
#[test]
fn a_flight_in_the_table_with_no_view_here_ends_as_no_view_and_not_as_dropped() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    let mut g = ground(1, basis_of(1));
    assert!(po_next_stale(&mut book, 2_000, &[g]).is_none());
    g.no_view = true;
    let (_, why) = po_next_stale(&mut book, 2_000, &[g]).unwrap();
    assert_eq!(why, PoEnd::NoView);
    assert_eq!(po_len(&book), 0);
}

// REQ: OA-FLT-071
#[test]
fn only_the_flights_that_changed_end_and_the_first_in_slot_order_goes_first() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    po_request(&mut book, flight(2), A, B, 1_000).unwrap();
    po_request(&mut book, flight(3), A, B, 1_000).unwrap();
    let basis: Vec<PoGround> = (1..=3)
        .map(|n| {
            let mut b = basis_of(n);
            if n >= 2 {
                b.owner = C;
            }
            ground(n, b)
        })
        .collect();
    let basis = &basis[..];
    let (done, _) = po_next_stale(&mut book, 2_000, basis).unwrap();
    assert_eq!(done.subject, flight(2));
    let (done, _) = po_next_stale(&mut book, 2_000, basis).unwrap();
    assert_eq!(done.subject, flight(3));
    assert!(po_next_stale(&mut book, 2_000, basis).is_none());
    assert_eq!(po_len(&book), 1);
    // The open one is flight 1, and it still has the handoff state it was asked in.
    let left = po_open(&book).next().unwrap();
    assert_eq!(left.subject, flight(1));
    assert_eq!(left.handoff, 0);
}

// REQ: OA-FLT-071
#[test]
fn a_request_remembers_the_handoff_state_it_was_made_in() {
    let mut book = po_new();
    po_request_during(&mut book, flight(1), A, B, 3, 1_000).unwrap();
    assert_eq!(po_open(&book).next().unwrap().handoff, 3);
    let mut now = basis_of(1);
    now.handoff = 3;
    assert!(po_next_stale(&mut book, 2_000, &[ground(1, now)]).is_none());
    now.handoff = 0;
    assert_eq!(
        po_next_stale(&mut book, 2_000, &[ground(1, now)])
            .unwrap()
            .1,
        PoEnd::HandedOff
    );
}

// REQ: OA-FLT-071
#[test]
fn a_ground_is_matched_by_flight_and_centre() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    let mut other_centre = ground(1, basis_of(1));
    other_centre.centre = *b"ZKC\0";
    let other_flight = ground(2, basis_of(2));
    let (_, why) = po_next_stale(&mut book, 2_000, &[other_centre, other_flight]).unwrap();
    assert_eq!(why, PoEnd::FlightDropped);
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    assert!(po_next_stale(&mut book, 2_000, &[other_flight, ground(1, basis_of(1))]).is_none());
}

// Derivation: the first flight has no view here and also a changed plan, owner and handoff; the
// reason is NoView, not PlanReplaced, so no_view is judged before every other ground. The second
// flight has the same changes with a view and is judged by the usual order, PlanReplaced.
// REQ: OA-FLT-071
#[test]
fn no_view_is_judged_before_every_other_ground() {
    let mut book = po_new();
    po_request(&mut book, flight(1), A, B, 1_000).unwrap();
    po_request(&mut book, flight(2), A, B, 1_000).unwrap();
    let changed = |n: u128, no_view: bool| {
        let mut b = basis_of(n);
        b.plan_id = [b'X'; 12];
        b.owner = C;
        b.handoff = b.handoff.wrapping_add(1);
        let mut g = ground(n, b);
        g.no_view = no_view;
        g
    };
    let grounds = [changed(1, true), changed(2, false)];
    let (done, why) = po_next_stale(&mut book, 2_000, &grounds).unwrap();
    assert_eq!((done.subject, why), (flight(1), PoEnd::NoView));
    let (done, why) = po_next_stale(&mut book, 2_000, &grounds).unwrap();
    assert_eq!((done.subject, why), (flight(2), PoEnd::PlanReplaced));
    assert_eq!(po_len(&book), 0);
}

// Derivation: three flights are stale in slot order 1, 2, 3. With flight 1 named as kept, the
// next one ended is flight 2, then 3, then none, and flight 1 stays open; the same holds for the
// entries that have waited their time. Without a kept entry the first in slot order goes first.
// REQ: OA-FLT-071
#[test]
fn an_entry_the_caller_keeps_does_not_hide_the_ones_after_it() {
    let mut book = po_new();
    for n in 1..=3 {
        po_request(&mut book, flight(n), A, B, 1_000).unwrap();
    }
    let grounds: Vec<PoGround> = (1..=3)
        .map(|n| {
            let mut b = basis_of(n);
            b.owner = C;
            ground(n, b)
        })
        .collect();
    let first = *po_open(&book).next().unwrap();
    let mut stale = book.clone();
    assert_eq!(
        po_next_stale_except(&mut stale, 2_000, &grounds, &[])
            .unwrap()
            .0
            .subject,
        flight(1)
    );
    let kept = [first];
    for n in [2, 3] {
        let (done, why) = po_next_stale_except(&mut book, 2_000, &grounds, &kept).unwrap();
        assert_eq!((done.subject, why), (flight(n), PoEnd::OwnerChanged));
    }
    assert!(po_next_stale_except(&mut book, 2_000, &grounds, &kept).is_none());
    assert_eq!(po_len(&book), 1);

    let mut book = po_new();
    for n in 1..=3 {
        po_request(&mut book, flight(n), A, B, 1_000).unwrap();
    }
    let due = 1_000 + PO_TIMEOUT_MS;
    for n in [2, 3] {
        let done = po_next_expired_except(&mut book, due, &kept).unwrap();
        assert_eq!(done.subject, flight(n));
    }
    assert!(po_next_expired_except(&mut book, due, &kept).is_none());
    assert_eq!(po_len(&book), 1);
}
