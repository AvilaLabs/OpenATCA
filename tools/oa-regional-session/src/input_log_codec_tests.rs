//! The input-log codec, byte for byte: every variant and inner enum value of the event, flight
//! operation, intent, handoff and source codecs, each with its tag bytes written out by hand so
//! encode and decode cannot be wrong together. An unknown tag, a truncated record and trailing
//! bytes are refused, and the event-count bound is exact.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::entry_audit::Stamp;
use crate::input::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, OperatorCommand,
    PositionAccuracy, RouteFixInput, RouteTextRef, RouteTexts, SourceKind, MAX_FILED_ROUTE_BYTES,
    MAX_LABEL_BYTES, MAX_ROUTE_FIXES,
};
use crate::input_log_codec::{
    decode_accuracy, decode_batch, decode_event as decode_event_into, decode_identity,
    decode_intent, decode_stamp, encode_accuracy, encode_batch, encode_event as encode_event_with,
    encode_identity, encode_intent, encode_stamp, CodecError, Dec, Enc,
};
use crate::ReceiptBatch;
use oa_display::interaction::{FlightIdentity, Intent};
use oa_flight::FlightKey;
use oa_regional_input::meter::{Frozen, Meter, MeterChange};
use std::collections::BTreeSet;
use std::fmt::Debug;

/// Byte builder for the expected forms: little-endian, written field by field.
#[derive(Default)]
pub(crate) struct B(pub(crate) Vec<u8>);

impl B {
    pub(crate) fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    pub(crate) fn u16(self, v: u16) -> Self {
        self.raw(&v.to_le_bytes())
    }
    pub(crate) fn u32(self, v: u32) -> Self {
        self.raw(&v.to_le_bytes())
    }
    pub(crate) fn i32(self, v: i32) -> Self {
        self.raw(&v.to_le_bytes())
    }
    pub(crate) fn u64(self, v: u64) -> Self {
        self.raw(&v.to_le_bytes())
    }
    pub(crate) fn i64(self, v: i64) -> Self {
        self.raw(&v.to_le_bytes())
    }
    pub(crate) fn raw(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }
    pub(crate) fn done(self) -> Vec<u8> {
        self.0
    }
}

/// The texts the route events of these tests carry, one at the start of its own store: a filed
/// route's `DCT ABC DEF` and an active cursor's `ABC/E`.
fn test_texts(event: &NormalizedEvent) -> RouteTexts {
    let mut texts = RouteTexts::new();
    match event.kind {
        EventKind::FiledRoute { .. } => {
            texts.push(b"DCT ABC DEF").unwrap();
        }
        EventKind::ActiveCursor { .. } => {
            texts.push(b"ABC/E").unwrap();
        }
        _ => {}
    }
    texts
}

fn encode_event(enc: &mut Enc, event: &NormalizedEvent) {
    encode_event_with(enc, event, &test_texts(event)).unwrap();
}

fn decode_event(dec: &mut Dec<'_>) -> Result<NormalizedEvent, CodecError> {
    decode_event_into(dec, &mut RouteTexts::new())
}

/// `N` bytes counting up from `start`, so every field of a record has a distinct pattern.
pub(crate) fn seq<const N: usize>(start: u8) -> [u8; N] {
    std::array::from_fn(|i| start.wrapping_add(u8::try_from(i).unwrap()))
}

/// Encode gives exactly `expect`; decode of `expect` gives the value and leaves nothing; every
/// proper prefix is truncated; one more byte is trailing.
pub(crate) fn check<T: PartialEq + Debug>(
    value: &T,
    expect: &[u8],
    enc: impl Fn(&mut Enc, &T),
    dec: impl Fn(&mut Dec<'_>) -> Result<T, CodecError>,
) {
    let mut e = Enc::new();
    enc(&mut e, value);
    assert_eq!(e.bytes, expect, "encode of {value:?}");
    let mut d = Dec::new(expect);
    assert_eq!(dec(&mut d).as_ref(), Ok(value), "decode of {value:?}");
    assert_eq!(d.finish(), Ok(()), "{value:?}");
    for cut in 0..expect.len() {
        let err = dec(&mut Dec::new(&expect[..cut])).err();
        assert_eq!(err, Some(CodecError::Truncated), "{value:?} cut at {cut}");
    }
    let mut long = expect.to_vec();
    long.push(0);
    let mut d = Dec::new(&long);
    assert_eq!(dec(&mut d).as_ref(), Ok(value), "{value:?} then a byte");
    assert_eq!(d.finish(), Err(CodecError::TrailingBytes), "{value:?}");
}

/// Decoding `bytes` gives exactly `err`.
pub(crate) fn refuses<T: Debug>(
    bytes: &[u8],
    dec: impl Fn(&mut Dec<'_>) -> Result<T, CodecError>,
    err: CodecError,
) {
    let got = dec(&mut Dec::new(bytes));
    assert_eq!(got.err(), Some(err), "{bytes:?}");
}

fn key() -> FlightKey {
    FlightKey {
        gufi: u128::from_le_bytes(seq(0)),
        callsign: seq(20),
        dep: seq(30),
        arr: seq(50),
        kind: 7,
    }
}

fn key_b(b: B) -> B {
    b.raw(&seq::<16>(0))
        .raw(&seq::<8>(20))
        .raw(&seq::<12>(30))
        .raw(&seq::<12>(50))
        .u8(7)
}

/// Every handoff operation with its tag, written by hand.
const HANDOFFS: [(HandoffOperation, u8); 6] = [
    (HandoffOperation::Update, 0),
    (HandoffOperation::Offer, 1),
    (HandoffOperation::Accept, 2),
    (HandoffOperation::Take, 3),
    (HandoffOperation::Retract, 4),
    (HandoffOperation::Fail, 5),
];

/// No wildcard: a new handoff operation does not compile until it is listed here.
fn handoff_slot(op: HandoffOperation) -> usize {
    match op {
        HandoffOperation::Update => 0,
        HandoffOperation::Offer => 1,
        HandoffOperation::Accept => 2,
        HandoffOperation::Take => 3,
        HandoffOperation::Retract => 4,
        HandoffOperation::Fail => 5,
    }
}

/// No wildcard: a new flight operation does not compile until it is listed here.
fn op_slot(op: &FlightOperation) -> usize {
    match op {
        FlightOperation::SetPlan { .. } => 0,
        FlightOperation::Depart => 1,
        FlightOperation::Complete => 2,
        FlightOperation::Cancel => 3,
        FlightOperation::Drop => 4,
        FlightOperation::SetPlanByKey { .. } => 5,
        FlightOperation::CancelPlanByKey { .. } => 6,
        FlightOperation::AssignAltitude { .. } => 7,
        FlightOperation::ClearAssignedAltitude => 8,
        FlightOperation::SetInterimAltitude { .. } => 9,
        FlightOperation::SetOwner { .. } => 10,
        FlightOperation::SetOwnerParts { .. } => 11,
        FlightOperation::SetOwnerByKey { .. } => 12,
        FlightOperation::SetAddress => 13,
        FlightOperation::SetDoubt { .. } => 14,
        FlightOperation::SetIdentity { .. } => 15,
        FlightOperation::Handoff { .. } => 16,
        FlightOperation::HandoffByKey { .. } => 17,
        FlightOperation::SetAircraftType { .. } => 18,
        FlightOperation::Live => 19,
        FlightOperation::SetBeacon { .. } => 20,
        FlightOperation::SetRvsm(_) => 28,
        FlightOperation::AssignAltitudeForm { .. } => 21,
        FlightOperation::AltitudeFormNotCarried { .. } => 22,
        FlightOperation::SetOwnerFromFeed { .. } => 23,
        FlightOperation::DoubtByKey { .. } => 24,
        FlightOperation::HandoffFromFeed { .. } => 25,
        FlightOperation::StatusFromFeed { .. } => 26,
        FlightOperation::TrackedFromFeed => 27,
    }
}

/// Each handoff operation in its three flight forms: entered, keyed and of the feed.
fn handoff_rows() -> Vec<(FlightOperation, Vec<u8>)> {
    let mut rows = Vec::new();
    for (operation, tag) in HANDOFFS {
        rows.push((
            FlightOperation::Handoff {
                operation,
                unit: seq(140),
            },
            B::default().u8(16).u8(tag).raw(&seq::<8>(140)).done(),
        ));
        rows.push((
            FlightOperation::HandoffByKey {
                key: key(),
                operation,
                from_unit: seq(150),
                to_unit: seq(160),
            },
            key_b(B::default().u8(17))
                .u8(tag)
                .raw(&seq::<8>(150))
                .raw(&seq::<8>(160))
                .done(),
        ));
        rows.push((
            FlightOperation::HandoffFromFeed {
                operation,
                from: seq(190),
                to: seq(200),
            },
            B::default()
                .u8(25)
                .u8(tag)
                .raw(&seq::<8>(190))
                .raw(&seq::<8>(200))
                .done(),
        ));
    }
    rows
}

fn flight_ops() -> Vec<(FlightOperation, Vec<u8>)> {
    let plan = seq::<12>(1);
    let mut rows = vec![
        (
            FlightOperation::SetPlan {
                plan_id: plan,
                status: 9,
            },
            B::default().u8(0).raw(&plan).u8(9).done(),
        ),
        (FlightOperation::Depart, vec![1]),
        (FlightOperation::Complete, vec![2]),
        (FlightOperation::Cancel, vec![3]),
        (FlightOperation::Drop, vec![4]),
        (
            FlightOperation::SetPlanByKey {
                key: key(),
                plan_id: plan,
                status: 3,
            },
            key_b(B::default().u8(5)).raw(&plan).u8(3).done(),
        ),
        (
            FlightOperation::CancelPlanByKey {
                key: key(),
                plan_id: plan,
            },
            key_b(B::default().u8(6)).raw(&plan).done(),
        ),
        (
            FlightOperation::AssignAltitude { altitude_ft: -1200 },
            B::default().u8(7).i32(-1200).done(),
        ),
        (FlightOperation::ClearAssignedAltitude, vec![8]),
        (
            FlightOperation::SetInterimAltitude {
                altitude_ft: Some(3500),
            },
            B::default().u8(9).u8(1).i32(3500).done(),
        ),
        (
            FlightOperation::SetInterimAltitude { altitude_ft: None },
            B::default().u8(9).u8(0).i32(0).done(),
        ),
        (
            FlightOperation::SetOwner { unit: seq(60) },
            B::default().u8(10).raw(&seq::<8>(60)).done(),
        ),
        (
            FlightOperation::SetOwnerParts {
                unit_code: seq(70),
                sector_code: seq(80),
            },
            B::default()
                .u8(11)
                .raw(&seq::<4>(70))
                .raw(&seq::<4>(80))
                .done(),
        ),
        (
            FlightOperation::SetOwnerByKey {
                key: key(),
                unit: seq(90),
            },
            key_b(B::default().u8(12)).raw(&seq::<8>(90)).done(),
        ),
        (
            FlightOperation::AssignAltitudeForm {
                form: 4,
                a_ft: 10_000,
                b_ft: 14_000,
            },
            B::default().u8(21).u8(4).i32(10_000).i32(14_000).done(),
        ),
        (
            FlightOperation::AltitudeFormNotCarried { interim: true },
            vec![22, 1],
        ),
        (
            FlightOperation::SetOwnerFromFeed {
                unit_code: seq(170),
                sector_code: seq(180),
            },
            B::default()
                .u8(23)
                .raw(&seq::<4>(170))
                .raw(&seq::<4>(180))
                .done(),
        ),
        (
            FlightOperation::StatusFromFeed {
                status: 2,
                plan_id: seq(190),
            },
            B::default().u8(26).u8(2).raw(&seq::<12>(190)).done(),
        ),
        (FlightOperation::SetAddress, vec![13]),
        (FlightOperation::Live, vec![19]),
        (FlightOperation::TrackedFromFeed, vec![27]),
        (
            FlightOperation::SetBeacon { code: 0o4123 },
            B::default().u8(20).u16(0o4123).done(),
        ),
        (FlightOperation::SetRvsm(Some(false)), vec![28, 0]),
        (FlightOperation::SetRvsm(None), vec![28, 2]),
        (
            FlightOperation::SetAircraftType { code: *b"B738" },
            B::default().u8(18).raw(b"B738").done(),
        ),
        (FlightOperation::SetDoubt { mask: 0b101 }, vec![14, 0b101]),
        (
            FlightOperation::SetIdentity {
                callsign: seq(100),
                departure: seq(110),
                arrival: seq(130),
            },
            B::default()
                .u8(15)
                .raw(&seq::<8>(100))
                .raw(&seq::<12>(110))
                .raw(&seq::<12>(130))
                .done(),
        ),
    ];
    rows.extend(handoff_rows());
    for stands in [true, false] {
        rows.push((
            FlightOperation::DoubtByKey {
                key: key(),
                mask: 0b10_0000,
                stands,
            },
            key_b(B::default().u8(24))
                .u8(0b10_0000)
                .u8(u8::from(stands))
                .done(),
        ));
    }
    rows
}

// REQ: OA-REG-078
#[test]
fn every_flight_operation_and_handoff_operation_has_its_exact_bytes() {
    assert_eq!(
        HANDOFFS
            .iter()
            .map(|(op, _)| handoff_slot(*op))
            .collect::<BTreeSet<_>>(),
        (0..6).collect()
    );
    let rows = flight_ops();
    assert_eq!(
        rows.iter()
            .map(|(op, _)| op_slot(op))
            .collect::<BTreeSet<_>>(),
        (0..29).collect()
    );
    for (op, bytes) in &rows {
        let framed = B::default().u8(3).raw(bytes).done();
        event_check(EventKind::Flight(*op), &framed);
    }
}

fn event(source: SourceKind, message: Option<u64>, kind: EventKind) -> NormalizedEvent {
    NormalizedEvent {
        input_receipt_ns: 1001,
        receipt_ns: 1002,
        source_ns: -1003,
        sequence: 77,
        source_message_id: message,
        source,
        identity: Identity {
            flight_gufi: u128::from_le_bytes(seq(200)),
            aircraft_address: 0xAB_CDEF,
        },
        centre: *b"ZAU1",
        kind,
    }
}

/// The bytes before an event's kind: three times, sequence, message id, source tag, identity,
/// centre.
fn event_head(source_tag: u8, message: Option<u64>) -> B {
    B::default()
        .i64(1001)
        .i64(1002)
        .i64(-1003)
        .u64(77)
        .u8(u8::from(message.is_some()))
        .u64(message.unwrap_or(0))
        .u8(source_tag)
        .raw(&seq::<16>(200))
        .u32(0xAB_CDEF)
        .raw(b"ZAU1")
}

/// A surveillance event with `kind` encodes to the head and `kind_bytes`, and back.
fn event_check(kind: EventKind, kind_bytes: &[u8]) {
    let value = event(SourceKind::Surveillance, None, kind);
    let expect = event_head(0, None).raw(kind_bytes).done();
    check(&value, &expect, encode_event, decode_event);
}

/// No wildcard: a new event kind does not compile until it is listed here.
fn kind_slot(kind: &EventKind) -> usize {
    match kind {
        EventKind::Position { .. } => 0,
        EventKind::Ground => 1,
        EventKind::GroundUnknown => 2,
        EventKind::Flight(_) => 3,
        EventKind::Operator(_) => 4,
        EventKind::Route { .. } => 5,
        EventKind::FiledRoute { .. } => 6,
        EventKind::ActiveCursor { .. } => 7,
        EventKind::FeedState { .. } => 8,
        EventKind::EmergencyStatus { .. } => 9,
        EventKind::Meter(_) => 10,
    }
}

/// A meter row and its bytes: the kind, then each field in its order.
fn meter_row() -> (EventKind, Vec<u8>) {
    let row = Meter {
        source: *b"ZAU\0",
        change: MeterChange::DeleteFix,
        plan_id: *b"PLAN00000001",
        callsign: *b"AAA1\0\0\0\0",
        departure: *b"ORD\0",
        arrival: *b"DEN\0",
        fix: *b"FIXAA\0\0\0",
        scheduling_fix: *b"FIXBB\0\0\0",
        sta_s: 5,
        eta_s: -1,
        frozen: Frozen::Yes,
    };
    let bytes = [
        &[10][..],
        b"ZAU\0",
        &[1],
        b"PLAN00000001",
        b"AAA1\0\0\0\0",
        b"ORD\0",
        b"DEN\0",
        b"FIXAA\0\0\0",
        b"FIXBB\0\0\0",
        &5i64.to_le_bytes(),
        &(-1i64).to_le_bytes(),
        &[2],
    ]
    .concat();
    (EventKind::Meter(row), bytes)
}

/// No wildcard: a new source does not compile until it is listed here.
fn source_slot(source: SourceKind) -> usize {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

/// No wildcard: a new intent does not compile until it is listed here.
fn intent_slot(intent: &Intent) -> usize {
    match intent {
        Intent::SetAssignedAltitude(_) => 0,
        Intent::ClearAssignedAltitude => 1,
        Intent::SetInterimAltitude(_) => 2,
        Intent::ClearInterimAltitude => 3,
        Intent::OfferHandoff(_) => 4,
        Intent::AcceptHandoff(_) => 5,
        Intent::TakeHandoff(_) => 6,
        Intent::CancelHandoff(_) => 7,
        Intent::UndoLast => 8,
        Intent::RequestPointOut(_) => 9,
        Intent::ApprovePointOut(_) => 10,
        Intent::RefusePointOut(_) => 11,
        Intent::CancelPointOut(_) => 12,
    }
}

fn intents() -> Vec<(Intent, Vec<u8>)> {
    vec![
        (
            Intent::SetAssignedAltitude(-5000),
            B::default().u8(0).i32(-5000).done(),
        ),
        (Intent::ClearAssignedAltitude, vec![1]),
        (
            Intent::SetInterimAltitude(3000),
            B::default().u8(2).i32(3000).done(),
        ),
        (Intent::ClearInterimAltitude, vec![3]),
        (Intent::OfferHandoff(7), B::default().u8(4).u32(7).done()),
        (Intent::AcceptHandoff(8), B::default().u8(5).u32(8).done()),
        (Intent::TakeHandoff(9), B::default().u8(6).u32(9).done()),
        (Intent::CancelHandoff(10), B::default().u8(7).u32(10).done()),
        (Intent::UndoLast, vec![8]),
        (
            Intent::RequestPointOut(11),
            B::default().u8(9).u32(11).done(),
        ),
        (
            Intent::ApprovePointOut(12),
            B::default().u8(10).u32(12).done(),
        ),
        (
            Intent::RefusePointOut(13),
            B::default().u8(11).u32(13).done(),
        ),
        (
            Intent::CancelPointOut(14),
            B::default().u8(12).u32(14).done(),
        ),
    ]
}

// REQ: OA-REG-078, OA-REG-096
#[test]
fn every_intent_has_its_exact_bytes_and_an_unknown_tag_is_refused() {
    let rows = intents();
    assert_eq!(
        rows.iter()
            .map(|(i, _)| intent_slot(i))
            .collect::<BTreeSet<_>>(),
        (0..13).collect()
    );
    for (intent, bytes) in &rows {
        check(intent, bytes, encode_intent, decode_intent);
    }
    refuses(&[13], decode_intent, CodecError::UnknownTag("intent", 13));
    refuses(&[255], decode_intent, CodecError::UnknownTag("intent", 255));
}

// REQ: OA-REG-078
#[test]
fn every_source_has_its_exact_tag() {
    let all = [
        (SourceKind::Surveillance, 0),
        (SourceKind::Flight, 1),
        (SourceKind::Route, 2),
        (SourceKind::Weather, 3),
        (SourceKind::Adaptation, 4),
    ];
    assert_eq!(
        all.iter()
            .map(|(s, _)| source_slot(*s))
            .collect::<BTreeSet<_>>(),
        (0..5).collect()
    );
    for (source, tag) in all {
        let value = event(source, Some(u64::MAX), EventKind::Ground);
        let expect = event_head(tag, Some(u64::MAX)).u8(1).done();
        check(&value, &expect, encode_event, decode_event);
    }
    let bad = event_head(5, None).u8(1).done();
    refuses(&bad, decode_event, CodecError::UnknownTag("source", 5));
}

fn accuracy(low: bool) -> PositionAccuracy {
    PositionAccuracy {
        pos_sigma_mm: 1500,
        vel_sigma_mmps: 250,
        vel_lag_ms: 120,
        has_velocity: true,
        low_quality: low,
        kind: oa_track::source_contract::ReportKind::Direct,
    }
}

// REQ: OA-TRK-463, OA-TRK-473, OA-ADSB-181, OA-ADSB-184
#[test]
fn the_source_kind_is_the_bits_above_the_low_quality_bit_and_direct_is_the_old_byte() {
    use oa_track::source_contract::ReportKind;
    for kind in ReportKind::ALL {
        for low in [false, true] {
            let value = PositionAccuracy {
                kind,
                ..accuracy(low)
            };
            let flags = u8::from(low) | ((kind.index() as u8) << 1);
            let expect = B::default()
                .u32(1500)
                .u32(250)
                .u32(120)
                .u8(1)
                .u8(flags)
                .done();
            check(&value, &expect, encode_accuracy, decode_accuracy);
        }
    }
    // A direct report is the one byte it always was: 0 or 1.
    let mut e = Enc::new();
    encode_accuracy(&mut e, &accuracy(false));
    assert_eq!(e.bytes.last(), Some(&0));
    let mut e = Enc::new();
    encode_accuracy(&mut e, &accuracy(true));
    assert_eq!(e.bytes.last(), Some(&1));
    // A kind past the last is refused, not read as another.
    let bad = B::default()
        .u32(1500)
        .u32(250)
        .u32(120)
        .u8(1)
        .u8(6 << 1)
        .done();
    refuses(
        &bad,
        decode_accuracy,
        CodecError::UnknownTag("source kind", 6),
    );
}

fn position(present: bool) -> (EventKind, Vec<u8>) {
    let kind = EventKind::Position {
        latitude_e7: 450_000_000,
        longitude_e7: -870_000_000,
        altitude_ft: present.then_some(35_000),
        east_mmps: -1234,
        north_mmps: 5678,
        vertical_rate_fpm: present.then_some(-640),
        track_callsign: present.then_some(*b"UAL123\0\0"),
        accuracy: accuracy(present),
        squawk: present.then_some(0o1200),
    };
    let b = B::default().u8(0).i32(450_000_000).i32(-870_000_000);
    let b = if present {
        b.u8(1).i32(35_000)
    } else {
        b.u8(0).i32(0)
    };
    let b = b.i32(-1234).i32(5678);
    let b = if present {
        b.u8(1).i32(-640).u8(1).raw(b"UAL123\0\0")
    } else {
        b.u8(0).i32(0).u8(0).raw(&[0; 8])
    };
    let b = b.u32(1500).u32(250).u32(120).u8(1).u8(u8::from(present));
    let b = if present {
        b.u8(1).u16(0o1200)
    } else {
        b.u8(0).u16(0)
    };
    (kind, b.done())
}

fn route_fixes() -> [RouteFixInput; MAX_ROUTE_FIXES] {
    std::array::from_fn(|i| {
        let n = i32::try_from(i).unwrap();
        RouteFixInput {
            name: seq(u8::try_from(i * 8).unwrap()),
            region: seq(u8::try_from(i).unwrap() + 100),
            latitude_e7: 1000 * n,
            longitude_e7: -2000 * n,
        }
    })
}

fn route_bytes() -> Vec<u8> {
    let mut b = B::default()
        .u8(5)
        .raw(&seq::<12>(1))
        .raw(&seq::<8>(40))
        .u8(3);
    for (i, fix) in route_fixes().iter().enumerate() {
        let n = i32::try_from(i).unwrap();
        b = b
            .raw(&seq::<8>(u8::try_from(i * 8).unwrap()))
            .raw(&seq::<4>(u8::try_from(i).unwrap() + 100))
            .i32(1000 * n)
            .i32(-2000 * n);
        assert_eq!(fix.latitude_e7, 1000 * n);
    }
    b.done()
}

fn text_256(text: &[u8]) -> [u8; MAX_FILED_ROUTE_BYTES] {
    let mut out = [0; MAX_FILED_ROUTE_BYTES];
    out[..text.len()].copy_from_slice(text);
    out
}

// REQ: OA-REG-078
#[test]
fn every_event_kind_has_its_exact_bytes() {
    let (full, full_bytes) = position(true);
    let (bare, bare_bytes) = position(false);
    let operator = OperatorCommand {
        plan_id: seq(1),
        target_generation: 11,
        view_sequence: 12,
        actor_unit: 13,
        intent: Intent::TakeHandoff(9),
    };
    let rows: Vec<(EventKind, Vec<u8>)> = vec![
        (full, full_bytes),
        (bare, bare_bytes),
        (EventKind::Ground, vec![1]),
        (EventKind::GroundUnknown, vec![2]),
        (
            EventKind::Operator(operator),
            B::default()
                .u8(4)
                .raw(&seq::<12>(1))
                .u32(11)
                .u32(12)
                .u32(13)
                .u8(6)
                .u32(9)
                .done(),
        ),
        (
            EventKind::Route {
                plan_id: seq(1),
                meter_fix: seq::<MAX_LABEL_BYTES>(40),
                fix_count: 3,
                fixes: route_fixes(),
            },
            route_bytes(),
        ),
        (
            EventKind::FiledRoute {
                plan_id: seq(1),
                meter_fix: seq(40),
                text: RouteTextRef { at: 0, len: 11 },
                requested_altitude_ft: 35_000,
            },
            B::default()
                .u8(6)
                .raw(&seq::<12>(1))
                .raw(&seq::<8>(40))
                .u16(11)
                .raw(&text_256(b"DCT ABC DEF"))
                .i32(35_000)
                .done(),
        ),
        (
            EventKind::ActiveCursor {
                plan_id: seq(1),
                route_payload_sha256: seq(50),
                fix: RouteTextRef { at: 0, len: 5 },
            },
            B::default()
                .u8(7)
                .raw(&seq::<12>(1))
                .raw(&seq::<32>(50))
                .u16(5)
                .raw(&text_256(b"ABC/E"))
                .done(),
        ),
        (
            EventKind::FeedState {
                available: true,
                reason: 4,
            },
            vec![8, 1, 4],
        ),
        (
            EventKind::FeedState {
                available: false,
                reason: 0,
            },
            vec![8, 0, 0],
        ),
        (EventKind::EmergencyStatus { status: 0 }, vec![9, 0]),
        (EventKind::EmergencyStatus { status: 7 }, vec![9, 7]),
        (EventKind::Flight(FlightOperation::Depart), vec![3, 1]),
        meter_row(),
    ];
    assert_eq!(
        rows.iter()
            .map(|(k, _)| kind_slot(k))
            .collect::<BTreeSet<_>>(),
        (0..11).collect()
    );
    for (kind, bytes) in rows {
        event_check(kind, &bytes);
    }
}

// REQ: OA-REG-078
#[test]
fn unknown_tags_and_bad_flags_are_refused_with_their_names() {
    let at = |tail: &[u8]| event_head(0, None).raw(tail).done();
    refuses(
        &at(&[11]),
        decode_event,
        CodecError::UnknownTag("event kind", 11),
    );
    refuses(
        &at(&[9, 8]),
        decode_event,
        CodecError::UnknownTag("emergency status", 8),
    );
    refuses(
        &at(&[3, 29]),
        decode_event,
        CodecError::UnknownTag("flight operation", 29),
    );
    refuses(
        &at(&[3, 16, 6]),
        decode_event,
        CodecError::UnknownTag("handoff", 6),
    );
    let b = key_b(B::default().u8(3).u8(17)).u8(6).done();
    refuses(&at(&b), decode_event, CodecError::UnknownTag("handoff", 6));
    refuses(
        &at(&[8, 2, 0]),
        decode_event,
        CodecError::UnknownTag("bool", 2),
    );
    let operator = B::default()
        .u8(4)
        .raw(&seq::<12>(1))
        .u32(1)
        .u32(2)
        .u32(3)
        .u8(13);
    refuses(
        &at(&operator.done()),
        decode_event,
        CodecError::UnknownTag("intent", 13),
    );
    let mut bad_flag = event_head(0, None).done();
    bad_flag[32] = 2;
    refuses(&bad_flag, decode_event, CodecError::UnknownTag("bool", 2));
}

fn batch(count: usize) -> ReceiptBatch {
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: 5_000,
        source_clock_regressions: 3,
        events: (0..count)
            .map(|_| event(SourceKind::Flight, None, EventKind::Ground))
            .collect(),
    }
}

// REQ: OA-REG-078
#[test]
fn a_batch_is_its_header_and_events_and_the_count_bound_is_exact() {
    let one = event_head(1, None).u8(1).done();
    let two = [one.clone(), one.clone()].concat();
    let bytes = B::default().i64(5_000).u64(3).u32(2).raw(&two).done();
    let value = batch(2);
    let enc = |e: &mut Enc, b: &ReceiptBatch| encode_batch(e, b).unwrap();
    check(&value, &bytes, enc, |d| decode_batch(d, 2));
    // The bound is inclusive: two events under a bound of two decode, three do not.
    let over = B::default()
        .i64(5_000)
        .u64(3)
        .u32(3)
        .raw(&two)
        .raw(&one)
        .done();
    refuses(
        &over,
        |d| decode_batch(d, 2),
        CodecError::BadValue("event count over bound"),
    );
    let header_only = B::default().i64(5_000).u64(3).u32(3).done();
    refuses(
        &header_only,
        |d| decode_batch(d, 2),
        CodecError::BadValue("event count over bound"),
    );
    // Exactly at the bound with no events behind it is truncation, not a bound error.
    let at_bound = B::default().i64(5_000).u64(3).u32(2).done();
    refuses(&at_bound, |d| decode_batch(d, 2), CodecError::Truncated);
    let empty = B::default().i64(5_000).u64(3).u32(0).done();
    check(&batch(0), &empty, enc, |d| decode_batch(d, 0));
}

// REQ: OA-REG-078
#[test]
fn the_stamp_and_identity_forms_are_exact() {
    let stamp = Stamp {
        wall_ms: -42,
        monotonic_ns: 99,
    };
    let bytes = B::default().i64(-42).u64(99).done();
    check(&stamp, &bytes, |e, s| encode_stamp(e, *s), decode_stamp);
    let identity = FlightIdentity {
        gufi: seq(1),
        aircraft_address: 0x0A0B_0C0D,
        centre: *b"ZAU1",
        plan_id: seq(30),
    };
    let bytes = B::default()
        .raw(&seq::<16>(1))
        .u32(0x0A0B_0C0D)
        .raw(b"ZAU1")
        .raw(&seq::<12>(30))
        .done();
    check(&identity, &bytes, encode_identity, decode_identity);
}

// REQ: OA-REG-078
#[test]
fn error_texts_and_the_end_of_a_record_are_exact() {
    assert_eq!(
        CodecError::Truncated.text(),
        "record body ends inside a field"
    );
    assert_eq!(
        CodecError::TrailingBytes.text(),
        "record body has bytes after its last field"
    );
    assert_eq!(
        CodecError::UnknownTag("intent", 9).text(),
        "unknown intent tag 9"
    );
    assert_eq!(CodecError::BadValue("count").text(), "invalid count");
    assert_eq!(Dec::new(&[]).finish(), Ok(()));
    assert_eq!(Dec::new(&[1]).finish(), Err(CodecError::TrailingBytes));
    let mut dec = Dec::new(&[1, 2]);
    dec.u8().unwrap();
    assert_eq!(dec.finish(), Err(CodecError::TrailingBytes));
    dec.u8().unwrap();
    assert_eq!(dec.finish(), Ok(()));
}
