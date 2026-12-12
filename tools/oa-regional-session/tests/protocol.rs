#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oa_regional_session::{parse_event_line, EventKind, InputError};

const POSITION: &str = "v1\t1000000000\t900000000\t1\tSURVEILLANCE\t00000000000000000000000000000385\tABC123\tZAU1\tPOS\t410000000\t-870000000\t35000\t180000\t0\t0";

#[test]
fn accepts_full_gufi_address_and_normalized_position() {
    let event = parse_event_line(POSITION).expect("fixture row is valid");
    assert_eq!(event.identity.flight_gufi, 0x385);
    assert_eq!(event.identity.aircraft_address, 0xabc123);
    assert_eq!(event.receipt_ns, 1_000_000_000);
    assert_eq!(event.source_ns, 900_000_000);
    assert!(matches!(
        event.kind,
        EventKind::Position {
            latitude_e7: 410_000_000,
            ..
        }
    ));
}

#[test]
fn rejects_future_source_time_and_invalid_full_identity() {
    let future = POSITION.replace("900000000", "1000000001");
    assert_eq!(
        parse_event_line(&future),
        Err(InputError::SourceAfterReceipt)
    );
    let no_gufi = POSITION.replace(
        "00000000000000000000000000000385",
        "00000000000000000000000000000000",
    );
    assert_eq!(
        parse_event_line(&no_gufi)
            .expect("unbound raw surveillance")
            .identity
            .flight_gufi,
        0
    );
    assert_eq!(
        parse_event_line(&POSITION.replace("ABC123", "0")),
        Err(InputError::EmptyIdentity)
    );
    assert_eq!(
        parse_event_line(
            "v1\t1000000000\t900000000\t2\tFLIGHT\t0\t0\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2"
        ),
        Err(InputError::EmptyIdentity)
    );
    let bad_address = POSITION.replace("ABC123", "2000000");
    assert_eq!(
        parse_event_line(&bad_address),
        Err(InputError::AddressOutOfRange)
    );
}

#[test]
fn rejects_bad_coordinates_and_wide_sector_codes() {
    let bad_lat = POSITION.replace("410000000", "900000001");
    assert_eq!(
        parse_event_line(&bad_lat),
        Err(InputError::InvalidCoordinate)
    );
    let owner = "v1\t1000000000\t900000000\t2\tFLIGHT\t00000000000000000000000000000385\tABC123\tZAU1\tFLIGHT\tOWNER\tZAU123456";
    assert_eq!(parse_event_line(owner), Err(InputError::InvalidLabel));
}

// REQ: OA-REG-006
#[test]
fn rejects_event_bodies_from_the_wrong_normalized_source() {
    let owner = "v1\t1000000000\t900000000\t1\tSURVEILLANCE\t00000000000000000000000000000385\tABC123\tZAU1\tFLIGHT\tOWNER\tZAU12";
    assert_eq!(
        parse_event_line(owner),
        Err(InputError::SourceEventMismatch)
    );
}

#[test]
fn rejects_oversized_line_before_tokenizing() {
    let line = "x".repeat(769);
    assert_eq!(parse_event_line(&line), Err(InputError::RowTooLong));
}

#[test]
fn accepts_the_synthetic_protocol_sample() {
    use oa_regional_session::{flush_receipt_group, session_cursor_new, session_total_events};

    let mut cursor = session_cursor_new();
    let sample = include_str!("../examples/synthetic-normalized.tsv");
    for line in sample.lines().skip(1) {
        let mut texts = oa_regional_session::RouteTexts::new();
        let event = oa_regional_session::parse_event_line_into(line, &mut texts)
            .expect("sample row is valid");
        let _ = oa_regional_session::push_event_with_text(&mut cursor, event, &texts)
            .expect("sample ordering is valid");
    }
    let _ = flush_receipt_group(&mut cursor).expect("sample flush succeeds");
    assert_eq!(session_total_events(&cursor), 21);
}

// REQ: OA-REG-005
#[test]
fn filed_route_preserves_bounded_source_text_without_guessing_geometry() {
    let row = "v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\tABC123\tZAU1\tFILED_ROUTE\tPLAN90100001\tDEST01\tFIX:FIXA:ZAU1:ENROUTE:FIX AIRWAY:V12:FIXA:FIXB PROC:KORD:ZAU1:STAR:STAR1:TRANS";
    let mut texts = oa_regional_session::RouteTexts::new();
    let event = oa_regional_session::parse_event_line_into(row, &mut texts)
        .expect("filed route row is valid");
    match event.kind {
        EventKind::FiledRoute { text, .. } => {
            assert_eq!(
                texts.get(text),
                Some(
                    &b"FIX:FIXA:ZAU1:ENROUTE:FIX AIRWAY:V12:FIXA:FIXB PROC:KORD:ZAU1:STAR:STAR1:TRANS"[..]
                )
            );
            // The row's text is the only text kept: nothing is held beyond it.
            assert_eq!(texts.len(), usize::from(text.len));
        }
        _ => panic!("filed route remains raw text"),
    }
}

// REQ: OA-REG-005
#[test]
fn rejects_filed_route_text_over_its_bound() {
    // The event holds 1,024 bytes of text, more than an OA-RS row can carry (768 bytes a line), so
    // the line limit refuses first: a row of text over the bound never reaches the field check.
    let route = "X".repeat(1025);
    let row = format!("v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\tABC123\tZAU1\tFILED_ROUTE\tPLAN90100001\tDEST01\t{route}");
    assert_eq!(parse_event_line(&row), Err(InputError::RowTooLong));
}
