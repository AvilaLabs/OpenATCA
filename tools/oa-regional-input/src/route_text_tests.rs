//! Tests of the route text held beside the events: the store's limits, the rows that carry
//! texts, a session cursor's copy of them, the test helpers, and a stream of SFDPS frames.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::input::{
    parse_event_line, parse_event_line_into, EventKind, InputError, RouteTextRef, RouteTexts,
    MAX_FILED_ROUTE_BYTES, MAX_ROUTE_TEXT_BYTES,
};
use crate::session::{flush_receipt_group, push_event_with_text, session_cursor_new, SessionError};

const FILED: &str = "v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\t000000\tZAU1\tFILED_ROUTE\tPLAN90100001\tDEST01\tKAAA..FIXA..KBBB";
const CURSOR: &str = "v1\t2000000000\t1900000000\t2\tROUTE\t00000000000000000000000000000385\tABC123\tZAU1\tCURSOR\tPLAN90100001\t0000000000000000000000000000000000000000000000000000000000000000\tFIX:FIXA";

// Derivation: the largest receipt group of an offline input is 8,192 events, each with a text of
// up to 1,024 bytes, so the store holds 8,192 times 1,024 bytes, 8,388,608, and not a byte more.
// REQ: OA-REG-005
#[test]
fn the_store_holds_8192_times_1024_bytes_and_says_whether_it_is_empty() {
    assert_eq!(MAX_ROUTE_TEXT_BYTES, 8_388_608);
    let mut texts = RouteTexts::new();
    assert!(texts.is_empty());
    assert_eq!(texts.len(), 0);
    let first = texts.push(b"A").unwrap();
    assert!(!texts.is_empty());
    assert_eq!(texts.len(), 1);
    texts.clear();
    assert!(texts.is_empty());
    assert_eq!(texts.get(first), None);
    let full = vec![b'F'; MAX_FILED_ROUTE_BYTES];
    for _ in 0..MAX_ROUTE_TEXT_BYTES / MAX_FILED_ROUTE_BYTES {
        texts.push(&full).unwrap();
    }
    assert_eq!(texts.len(), MAX_ROUTE_TEXT_BYTES);
    assert_eq!(texts.push(b"X"), Err(InputError::InvalidLabel));
    assert!(texts.push(b"").is_ok());
    assert_eq!(texts.len(), MAX_ROUTE_TEXT_BYTES);
    // A text one byte over the longest is refused whatever the room.
    let mut roomy = RouteTexts::new();
    assert_eq!(
        roomy.push(&vec![b'L'; MAX_FILED_ROUTE_BYTES + 1]),
        Err(InputError::InvalidLabel)
    );
    assert!(roomy.push(&full).is_ok());
}

// Derivation: an ADDRESS row and a LIVE row name their operation and nothing else, so ten
// fields; one more is refused, as is a row that stops short.
// REQ: OA-REG-002
#[test]
fn an_address_row_and_a_live_row_have_exactly_the_fields_of_their_operation() {
    let head = "v1\t1000000000\t900000000\t1\tFLIGHT\t00000000000000000000000000000385\tABC123\tZAU1\tFLIGHT";
    for operation in ["ADDRESS", "LIVE"] {
        let row = format!("{head}\t{operation}");
        assert!(parse_event_line(&row).is_ok(), "{operation}");
        assert!(
            parse_event_line(&format!("{row}\textra")).is_err(),
            "{operation}"
        );
    }
}

// Derivation: pushing a filed route or a cursor copies its text into the group's own store and
// the event then names the copy, whatever place it named before; a text the given store does not
// hold is refused for either kind and the cursor stays as it was.
// REQ: OA-REG-005
#[test]
fn a_cursor_keeps_the_text_of_each_event_it_admits_and_refuses_a_text_it_is_not_given() {
    let mut texts = RouteTexts::new();
    texts.push(&[b'#'; 40]).unwrap();
    let filed = parse_event_line_into(FILED, &mut texts).unwrap();
    let cursor_event = parse_event_line_into(CURSOR, &mut texts).unwrap();
    let EventKind::FiledRoute {
        text: filed_ref, ..
    } = filed.kind
    else {
        panic!("a filed route");
    };
    let EventKind::ActiveCursor { fix: fix_ref, .. } = cursor_event.kind else {
        panic!("a cursor");
    };
    // Both places are past the 40 bytes ahead of them: a push that did not rewrite them would
    // leave the batch's store unable to answer.
    assert_eq!((filed_ref.at, fix_ref.at), (40, 56));
    let mut cursor = session_cursor_new();
    assert!(push_event_with_text(&mut cursor, filed, &texts)
        .unwrap()
        .is_none());
    let closed = push_event_with_text(&mut cursor, cursor_event, &texts)
        .unwrap()
        .expect("the first group closes");
    let EventKind::FiledRoute { text, .. } = closed.events[0].kind else {
        panic!("a filed route");
    };
    assert_eq!(closed.route_text.get(text), Some(&b"KAAA..FIXA..KBBB"[..]));
    assert_eq!(closed.route_text.len(), 16);
    let last = flush_receipt_group(&mut cursor).unwrap().unwrap();
    let EventKind::ActiveCursor { fix, .. } = last.events[0].kind else {
        panic!("a cursor");
    };
    assert_eq!(last.route_text.get(fix), Some(&b"FIX:FIXA"[..]));
    assert_eq!(last.route_text.len(), 8);
    // A store without the text, for either kind.
    let mut cursor = session_cursor_new();
    let empty = RouteTexts::new();
    assert_eq!(
        push_event_with_text(&mut cursor, filed, &empty).unwrap_err(),
        SessionError::RouteTextMissing
    );
    assert_eq!(
        push_event_with_text(&mut cursor, cursor_event, &empty).unwrap_err(),
        SessionError::RouteTextMissing
    );
    assert!(flush_receipt_group(&mut cursor).unwrap().is_none());
}

// Derivation: `compact` makes a batch's own store of the texts its events name, in event order,
// and `all` gives the whole store the thread has kept; each gives texts that read back.
// REQ: OA-REG-005
#[test]
fn the_test_helpers_give_a_batch_its_texts_and_the_thread_all_of_them() {
    use crate::test_texts::{all, compact, parse};
    let mut events = vec![parse(FILED).unwrap(), parse(CURSOR).unwrap()];
    let whole = all();
    let EventKind::FiledRoute {
        text: filed_ref, ..
    } = events[0].kind
    else {
        panic!("a filed route");
    };
    assert_eq!(whole.get(filed_ref), Some(&b"KAAA..FIXA..KBBB"[..]));
    let own = compact(&mut events);
    assert_eq!(own.len(), 24);
    let EventKind::FiledRoute { text, .. } = events[0].kind else {
        panic!("a filed route");
    };
    let EventKind::ActiveCursor { fix, .. } = events[1].kind else {
        panic!("a cursor");
    };
    assert_eq!(own.get(text), Some(&b"KAAA..FIXA..KBBB"[..]));
    assert_eq!(own.get(fix), Some(&b"FIX:FIXA"[..]));
}

// Derivation: a filed route and an active cursor each name a text, and no other kind of event
// does; the place can be read and set for both.
// REQ: OA-REG-005
#[test]
fn only_a_filed_route_and_an_active_cursor_name_a_text_and_each_can_be_moved() {
    let mut texts = RouteTexts::new();
    let mut filed = parse_event_line_into(FILED, &mut texts).unwrap();
    let mut cursor = parse_event_line_into(CURSOR, &mut texts).unwrap();
    let mut position = parse_event_line(
        "v1\t2000000000\t1000000000\t1\tSURVEILLANCE\t0\tabcdef\tZAU1\tPOS\t410000000\t-870000000\t100000\t123\t-456\t500",
    )
    .unwrap();
    assert_eq!(
        texts.get(filed.kind.route_text().unwrap()),
        Some(&b"KAAA..FIXA..KBBB"[..])
    );
    assert_eq!(
        texts.get(cursor.kind.route_text().unwrap()),
        Some(&b"FIX:FIXA"[..])
    );
    assert_eq!(position.kind.route_text(), None);
    assert_eq!(position.kind.route_text_mut(), None);
    let moved = RouteTextRef { at: 7, len: 3 };
    *filed.kind.route_text_mut().unwrap() = moved;
    *cursor.kind.route_text_mut().unwrap() = moved;
    assert_eq!(filed.kind.route_text(), Some(moved));
    assert_eq!(cursor.kind.route_text(), Some(moved));
}
