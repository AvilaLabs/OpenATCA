#![allow(clippy::expect_used, clippy::panic)]

use oa_flight::{po_len, po_new, PoEvent, PoRefusal, PoState, PoSubject, PointOutBook};
use oa_nam::frame::frame;
use oa_nam::{bare, encode, parse, session, Facility, Field31, Header, Kind, MsgId};
use oa_regional_session::nam_handoff::{
    nam_session_ingress_local_event, nam_session_ingress_new, nam_session_ingress_receive,
    nam_session_ingress_state, NamSessionIngress, SessionAcceptedMessage,
};
use oa_regional_session::nam_pointout::{
    receive_answer, receive_poi, NamPointOutError, PoiTarget, PointOutState,
};

const KZMP: Facility = Facility(*b"KZMP");
const CZWG: Facility = Facility(*b"CZWG");
const KZBW: Facility = Facility(*b"KZBW");
const POI: &str = "(POIKZMP/CZWG812KZMP/CZWG801-DLH499/A3407-KMSP-CYOW-CZWGAA-13242934462034N0780521WN043327629F349)";
const PLA: &str = "(PLACZWG/KZMP202KZMP/CZWG812-CZWGAA)";
const POA: &str = "(POACZWG/KZMP438KZMP/CZWG812-DLH499-KMSP-CYOW-CZWGAA)";
const POJ: &str = "(POJCZWG/KZMP439KZMP/CZWG812-DLH499-KMSP-CYOW-CZWGAA)";

fn header(
    kind: Kind,
    sender: Facility,
    receiver: Facility,
    number: u16,
    reference: Option<MsgId>,
) -> Header {
    Header {
        kind,
        id: MsgId {
            sender,
            receiver,
            number,
        },
        reference,
    }
}

fn framed(template: &str, h: Header, f31: Option<Field31>) -> Vec<u8> {
    let mut message = parse(template.as_bytes()).expect("source fixture parses");
    message.header = h;
    if f31.is_some() {
        message.f31 = f31;
    }
    frame(&encode(&message).expect("synthetic message encodes")).expect("synthetic message frames")
}

fn framed_header(h: Header) -> Vec<u8> {
    frame(&encode(&bare(h)).expect("synthetic header message encodes")).expect("header frames")
}

fn active_ingress(local: Facility, peer: Facility) -> NamSessionIngress {
    let config = session::default_config(local, peer);
    let mut ingress = nam_session_ingress_new(config);
    let actions = nam_session_ingress_local_event(&mut ingress, session::Event::Activate, 0)
        .expect("local activation event");
    let [session::Action::SendIrq { number }] = actions.as_slice() else {
        panic!("activation sends IRQ");
    };
    let irs = framed_header(header(
        Kind::Irs,
        peer,
        local,
        0,
        Some(MsgId {
            sender: local,
            receiver: peer,
            number: *number,
        }),
    ));
    let received = nam_session_ingress_receive(&mut ingress, &irs, 1)
        .expect("encoded IRS reaches NAM session");
    assert!(received.accepted.is_none());
    assert!(received.actions.as_slice().is_empty());
    assert_eq!(
        nam_session_ingress_state(&ingress).state,
        session::State::Active
    );
    ingress
}

fn admit(ingress: &mut NamSessionIngress, bytes: &[u8], now_ms: u64) -> SessionAcceptedMessage {
    nam_session_ingress_receive(ingress, bytes, now_ms)
        .expect("framed input reaches session")
        .accepted
        .expect("NAM session admitted an application message")
}

fn subject() -> PoSubject {
    PoSubject {
        gufi: 7,
        address: 0x12_3456,
        centre: *b"KZMP",
        plan_id: *b"PLAN00000001",
    }
}

fn target() -> PoiTarget {
    PoiTarget {
        subject: subject(),
        handoff: 0,
        expected_destination_sector: Some(*b"AA"),
        origin_unit: *b"KZMP4200",
        destination_unit: *b"CZWG1A00",
    }
}

fn sector(facility: Facility, sector: &[u8; 2]) -> Option<Field31> {
    Some(Field31 {
        facility,
        sector: Some(*sector),
        text: None,
    })
}

/// An origin-side ingress with a POI outstanding, and the number the session gave it.
fn pending_poi_ingress() -> (NamSessionIngress, u16) {
    let mut ingress = active_ingress(KZMP, CZWG);
    let actions =
        nam_session_ingress_local_event(&mut ingress, session::Event::SendAtm(Kind::Poi), 2)
            .expect("local POI event");
    let [session::Action::SendAtm {
        kind: Kind::Poi,
        number,
    }] = actions.as_slice()
    else {
        panic!("POI is numbered by the session");
    };
    (ingress, *number)
}

fn poi_token(number: u16) -> SessionAcceptedMessage {
    let bytes = framed(
        POI,
        header(Kind::Poi, KZMP, CZWG, number, None),
        sector(CZWG, b"AA"),
    );
    admit(&mut active_ingress(CZWG, KZMP), &bytes, 3)
}

/// A freshly accepted POI, at 3 s.
fn opened() -> (PointOutBook, PointOutState) {
    let mut book = po_new();
    let (state, done) = receive_poi(
        &poi_token(pending_poi_ingress().1),
        target(),
        &mut book,
        3_000_000_000,
        3_000_000_000,
        3,
    )
    .expect("POI opens the point-out");
    assert_eq!(done.event, PoEvent::Request);
    assert_eq!(done.after, PoState::Open);
    assert_eq!(state.poi_id().number, pending_poi_ingress().1);
    (book, state)
}

fn answer(
    template: &str,
    kind: Kind,
    sender: Facility,
    receiver: Facility,
    reference: MsgId,
    f31: Option<Field31>,
) -> SessionAcceptedMessage {
    let bytes = framed(
        template,
        header(kind, sender, receiver, 1, Some(reference)),
        f31,
    );
    admit(&mut active_ingress(receiver, sender), &bytes, 4)
}

fn pla(state: &PointOutState) -> SessionAcceptedMessage {
    let bytes = framed(
        PLA,
        header(Kind::Pla, CZWG, KZMP, 1, Some(state.poi_id())),
        sector(CZWG, b"AA"),
    );
    let (mut ingress, _) = pending_poi_ingress();
    admit(&mut ingress, &bytes, 4)
}

fn poa(state: &PointOutState) -> SessionAcceptedMessage {
    answer(
        POA,
        Kind::Poa,
        CZWG,
        KZMP,
        state.poi_id(),
        sector(CZWG, b"AA"),
    )
}

fn poj(state: &PointOutState) -> SessionAcceptedMessage {
    answer(
        POJ,
        Kind::Poj,
        CZWG,
        KZMP,
        state.poi_id(),
        sector(CZWG, b"AA"),
    )
}

const T: (i64, i64, u64) = (5_000_000_000, 5_000_000_000, 5);

// REQ: OA-A7-010
#[test]
fn a_poi_opens_the_point_out_and_a_poa_or_a_poj_ends_it_through_the_book() {
    let (mut book, mut state) = opened();
    assert_eq!(po_len(&book), 1);
    let open = oa_flight::po_open(&book).next().expect("one open");
    assert_eq!(open.subject, subject());
    assert_eq!(open.from, *b"KZMP4200");
    assert_eq!(open.to, *b"CZWG1A00");
    assert_eq!(open.requested_ms, 3_000);
    // The PLA acknowledges and changes nothing in the book.
    let before = book.clone();
    assert_eq!(
        receive_answer(&pla(&state), &mut state, &mut book, T.0, T.1, T.2),
        Ok(None)
    );
    assert_eq!(book, before);
    // The POA approves.
    let done = receive_answer(&poa(&state), &mut state, &mut book, T.0, T.1, T.2)
        .expect("POA")
        .expect("an approval");
    assert_eq!(
        (done.event, done.before, done.after),
        (PoEvent::Approve, PoState::Open, PoState::Approved)
    );
    assert_eq!(
        (done.from, done.to, done.at_ms),
        (*b"KZMP4200", *b"CZWG1A00", 5_000)
    );
    assert_eq!(po_len(&book), 0);
    // Nothing more is taken for it.
    assert_eq!(
        receive_answer(&poa(&state), &mut state, &mut book, T.0, T.1, T.2),
        Err(NamPointOutError::ClosedPointOut)
    );
    // A POJ refuses, without a PLA first.
    let (mut book, mut state) = opened();
    let done = receive_answer(&poj(&state), &mut state, &mut book, T.0, T.1, T.2)
        .expect("POJ")
        .expect("a refusal");
    assert_eq!(
        (done.event, done.after),
        (PoEvent::Refuse, PoState::Refused)
    );
    assert_eq!(po_len(&book), 0);
}

// REQ: OA-A7-010
#[test]
fn a_poi_that_does_not_match_the_target_is_refused_and_the_book_is_unchanged() {
    let mut book = po_new();
    let now = (3_000_000_000, 3_000_000_000, 3);
    // Another kind is not a POI.
    let poa_token = answer(
        POA,
        Kind::Poa,
        CZWG,
        KZMP,
        MsgId {
            sender: KZMP,
            receiver: CZWG,
            number: 1,
        },
        sector(CZWG, b"AA"),
    );
    assert_eq!(
        receive_poi(&poa_token, target(), &mut book, now.0, now.1, now.2).err(),
        Some(NamPointOutError::UnexpectedKind)
    );
    // The sector must be the expected one.
    let mut other_sector = target();
    other_sector.expected_destination_sector = Some(*b"BB");
    assert_eq!(
        receive_poi(
            &poi_token(pending_poi_ingress().1),
            other_sector,
            &mut book,
            now.0,
            now.1,
            now.2
        )
        .err(),
        Some(NamPointOutError::IdentityMismatch)
    );
    // The same unit on both sides is the book's refusal.
    let mut same = target();
    same.destination_unit = same.origin_unit;
    assert_eq!(
        receive_poi(
            &poi_token(pending_poi_ingress().1),
            same,
            &mut book,
            now.0,
            now.1,
            now.2
        )
        .err(),
        Some(NamPointOutError::Book(PoRefusal::BadPosition))
    );
    // Bad capture times and sequence.
    for (when, error) in [
        (
            (3_000_000_000, 2_000_000_000, 3),
            NamPointOutError::InvalidTime,
        ),
        (
            (-1_000_000, 3_000_000_000, 3),
            NamPointOutError::InvalidTime,
        ),
        (
            (3_000_000_001, 3_000_000_001, 3),
            NamPointOutError::InvalidTime,
        ),
        (
            (3_000_000_000, 3_000_000_001, 3),
            NamPointOutError::InvalidTime,
        ),
        (
            (3_000_000_000, 3_000_000_000, 0),
            NamPointOutError::InvalidSequence,
        ),
    ] {
        assert_eq!(
            receive_poi(
                &poi_token(pending_poi_ingress().1),
                target(),
                &mut book,
                when.0,
                when.1,
                when.2
            )
            .err(),
            Some(error),
            "{when:?}"
        );
    }
    assert_eq!(book, po_new());
    // A second POI for the same flight and unit is refused, the first stays.
    let (mut book, _) = opened();
    let before = book.clone();
    assert_eq!(
        receive_poi(
            &poi_token(pending_poi_ingress().1),
            target(),
            &mut book,
            4_000_000_000,
            4_000_000_000,
            4
        )
        .err(),
        Some(NamPointOutError::Book(PoRefusal::AlreadyOpen))
    );
    assert_eq!(book, before);
}

// REQ: OA-A7-010
#[test]
fn an_answer_from_the_wrong_peer_for_another_poi_or_of_the_wrong_kind_is_refused_unchanged() {
    let (mut book, mut state) = opened();
    let (book0, state0) = (book.clone(), state.clone());
    let rti = state.poi_id();
    let other_ref = MsgId {
        sender: KZMP,
        receiver: CZWG,
        number: 813,
    };
    let cases: Vec<(SessionAcceptedMessage, NamPointOutError)> = vec![
        // Sender only wrong, receiver only wrong.
        (
            answer(POA, Kind::Poa, KZBW, KZMP, rti, sector(KZBW, b"AA")),
            NamPointOutError::WrongPeer,
        ),
        (
            answer(POA, Kind::Poa, CZWG, KZBW, rti, sector(CZWG, b"AA")),
            NamPointOutError::WrongPeer,
        ),
        // Another POI.
        (
            answer(POA, Kind::Poa, CZWG, KZMP, other_ref, sector(CZWG, b"AA")),
            NamPointOutError::ReferenceMismatch,
        ),
        // Not an answer.
        (
            answer(POI, Kind::Poi, CZWG, KZMP, rti, sector(CZWG, b"AA")),
            NamPointOutError::UnexpectedKind,
        ),
        // The wrong sector, and the wrong facility in Field 31.
        (
            answer(POA, Kind::Poa, CZWG, KZMP, rti, sector(CZWG, b"BB")),
            NamPointOutError::IdentityMismatch,
        ),
        (
            answer(POA, Kind::Poa, CZWG, KZMP, rti, sector(KZBW, b"AA")),
            NamPointOutError::IdentityMismatch,
        ),
    ];
    for (token, error) in &cases {
        assert_eq!(
            receive_answer(token, &mut state, &mut book, T.0, T.1, T.2),
            Err(*error)
        );
        assert_eq!((&book, &state), (&book0, &state0));
    }
    // Bad time and sequence, on a good answer.
    let good = poa(&state);
    assert_eq!(
        receive_answer(&good, &mut state, &mut book, T.0, T.1 - 1, T.2),
        Err(NamPointOutError::InvalidTime)
    );
    assert_eq!(
        receive_answer(&good, &mut state, &mut book, T.0, T.1, 0),
        Err(NamPointOutError::InvalidSequence)
    );
    assert_eq!((&book, &state), (&book0, &state0));
    // A second PLA is out of order.
    assert_eq!(
        receive_answer(&pla(&state), &mut state, &mut book, T.0, T.1, T.2),
        Ok(None)
    );
    assert_eq!(
        receive_answer(&pla(&state), &mut state, &mut book, T.0, T.1, T.2),
        Err(NamPointOutError::InvalidTransition)
    );
}

// REQ: OA-A7-010
#[test]
fn an_answer_after_the_book_timeout_or_for_a_point_out_no_longer_open_is_the_books_refusal() {
    // 3 s open, answered at 63 s: the 60 s wait is over.
    let (mut book, mut state) = opened();
    let before = (book.clone(), state.clone());
    let late = 63_000_000_000;
    assert_eq!(
        receive_answer(&poa(&state), &mut state, &mut book, late, late, 5),
        Err(NamPointOutError::Book(PoRefusal::TimedOut))
    );
    assert_eq!((book.clone(), state.clone()), before);
    // Just inside it, the answer is taken.
    let inside = 62_999_000_000;
    assert!(receive_answer(&poa(&state), &mut state, &mut book, inside, inside, 5).is_ok());
    // A POA when the book holds no such point-out (it ended some other way) is NoneOpen.
    let (mut book, mut state) = opened();
    let mut empty = po_new();
    assert_eq!(
        receive_answer(&poj(&state), &mut state, &mut empty, T.0, T.1, T.2),
        Err(NamPointOutError::Book(PoRefusal::NoneOpen))
    );
    assert_eq!(po_len(&book), 1);
    let _ = &mut book;
}

// REQ: OA-A7-010
#[test]
fn the_same_messages_give_the_same_book_and_transitions() {
    let run = || {
        let (mut book, mut state) = opened();
        let acknowledged = receive_answer(&pla(&state), &mut state, &mut book, T.0, T.1, T.2);
        let done = receive_answer(&poa(&state), &mut state, &mut book, T.0, T.1, T.2);
        (book, acknowledged, done)
    };
    assert_eq!(run(), run());
}

// REQ: OA-A7-010
#[test]
fn a_poi_with_no_sector_leaves_the_sector_of_the_answer_unchecked() {
    let mut open_target = target();
    open_target.expected_destination_sector = None;
    let bytes = framed(
        POI,
        header(Kind::Poi, KZMP, CZWG, pending_poi_ingress().1, None),
        Some(Field31 {
            facility: CZWG,
            sector: None,
            text: None,
        }),
    );
    let token = admit(&mut active_ingress(CZWG, KZMP), &bytes, 3);
    let mut book = po_new();
    let (mut state, _) = receive_poi(
        &token,
        open_target,
        &mut book,
        3_000_000_000,
        3_000_000_000,
        3,
    )
    .expect("a POI with no sector matches a target with none");
    // A POI that did name one does not match it.
    assert_eq!(
        receive_poi(
            &poi_token(pending_poi_ingress().1),
            open_target,
            &mut po_new(),
            3_000_000_000,
            3_000_000_000,
            3
        )
        .err(),
        Some(NamPointOutError::IdentityMismatch)
    );
    let answer_bb = answer(
        POA,
        Kind::Poa,
        CZWG,
        KZMP,
        state.poi_id(),
        sector(CZWG, b"BB"),
    );
    assert!(receive_answer(&answer_bb, &mut state, &mut book, T.0, T.1, T.2).is_ok());
}
