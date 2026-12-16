//! ABI (OA-NAM-040, OA-NAM-041): its Field 22 is applied to the held plan, it must name the plan,
//! and once a transfer of control has begun it is refused and counted.

use super::*;
use crate::nam_flight::{
    nam_flight_abi_refused_after_transfer, nam_flight_aircraft, nam_flight_callsign,
};

const PLAN: [u8; 12] = *b"PLAN00000001";

struct Rig {
    runtime: NamFlightRuntime,
    flights: FlightDriver,
    routes: RouteStore,
    ingress: NamSessionIngress,
    model: Model,
    next: u16,
}

impl Rig {
    fn new() -> Self {
        Self {
            runtime: nam_flight_runtime_new(4).expect("bounded NAM plans"),
            flights: flight_driver_new(FlightDriverConfig {
                flight_capacity: 4,
                refusal_log_capacity: 8,
                conflict_log_capacity: 8,
            })
            .expect("bounded flight driver"),
            routes: route::route_store_new([0; 32]),
            ingress: active_ingress(),
            model: model_fixture(),
            next: 1,
        }
    }

    fn send(&mut self, kind: Kind) -> NamFlightResult {
        let message = message(kind, self.next);
        self.send_message(message)
    }

    fn send_message(&mut self, mut message: Message) -> NamFlightResult {
        let number = self.next;
        self.next += 1;
        message.header.id.number = number;
        let bytes = frame(&encode(&message).expect("encodes")).expect("frames");
        let (session, applied) = nam_flight_receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.ingress,
            &bytes,
            u64::from(number) + 2,
            context(i64::from(number), 100 + number),
            &self.model,
            &[],
            Profile::Core,
        )
        .expect("normal NAM ingress path");
        assert!(session.accepted.is_some());
        applied.expect("session token reaches flight application")
    }

    fn label(&self, revision: usize, index: usize) -> Option<String> {
        let label = self
            .routes
            .revisions
            .get(revision)?
            .converted
            .ident
            .get(index)?;
        Some(String::from_utf8_lossy(label.bytes.get(..4)?).into_owned())
    }

    fn key(&self) -> FlightKey {
        context(1, 100).key
    }

    fn estimate(&self) -> Option<BoundaryEstimate> {
        nam_flight_estimate(&self.runtime, self.key(), PLAN)
    }

    fn unchanged_since(&self, plans: &[FiledPlan], revisions: usize) -> bool {
        self.runtime.plans == plans && self.routes.revisions.len() == revisions
    }
}

/// The ABI fixture with its Field 22 `amendment` replaced in kind.
fn with_amendment(mut abi: Message, data: AmendData) -> Message {
    let slot = abi
        .f22
        .iter_mut()
        .find(|held| std::mem::discriminant(&held.data) == std::mem::discriminant(&data))
        .expect("the ABI carries that amendment");
    slot.data = data;
    abi
}

fn lrm_code(result: &NamFlightResult) -> u8 {
    let text = match result.reply.f18.as_ref() {
        Some(model::Field18::Items(items)) => items.first().map(|item| item.text.as_str()),
        _ => None,
    }
    .expect("an LRM carries its RMK");
    oa_nam::field::parse_lrm_text(text)
        .expect("stable LRM text")
        .code
}

// REQ: OA-NAM-043
#[test]
fn an_abi_applies_its_field_22_route_aircraft_data_and_estimate_in_one_step() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let filed = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN).expect("FPL aircraft data");
    assert_eq!(rig.routes.revisions.len(), 1);
    assert_eq!(rig.label(0, 1).as_deref(), Some("FIXB"));
    let result = rig.send(Kind::Abi);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(result.reply.header.kind, Kind::Lam);
    // Its route replaced the filed one, through a new revision of the one pipeline.
    assert_eq!(rig.routes.revisions.len(), 2);
    assert_eq!(rig.label(1, 1).as_deref(), Some("FIXC"));
    // Its aircraft data replaced the FPL's, part by part, and says so.
    assert!(result.aircraft_changed);
    let held = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN).expect("aircraft data");
    assert_ne!(held.aircraft, filed.aircraft);
    let sent = message(Kind::Abi, 1)
        .f22
        .iter()
        .find_map(|held| match &held.data {
            AmendData::F09(field) => Some(field.clone()),
            _ => None,
        });
    assert_eq!(held.aircraft, sent);
    assert_eq!(
        held.equipment, filed.equipment,
        "a part the ABI lacks stays"
    );
    // Its Field 14 is the plan's estimate, from the ABI.
    let kept = rig.estimate().expect("the ABI's estimate");
    assert_eq!(kept.kind, Kind::Abi);
    assert_eq!(kept.number, 2);
    assert_eq!(kept.point_text(), "41N040W");
    // The callsign is the plan's own, unchanged.
    let mut name = [0u8; 8];
    name[..6].copy_from_slice(b"N12345");
    assert_eq!(
        nam_flight_callsign(&rig.runtime, rig.key(), PLAN),
        Some(name)
    );
}

// REQ: OA-NAM-043
#[test]
fn an_abi_that_repeats_the_aircraft_data_held_changes_none_and_one_that_differs_does() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let filed = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN).expect("aircraft data");
    let same = with_amendment(
        message(Kind::Abi, 2),
        AmendData::F09(filed.aircraft.clone().expect("FPL Field 9")),
    );
    let result = rig.send_message(same);
    assert!(result.applied, "{:?}", result.rejection);
    assert!(!result.aircraft_changed, "the same Field 9 changes nothing");
    assert_eq!(
        nam_flight_aircraft(&rig.runtime, rig.key(), PLAN).expect("kept"),
        filed
    );
    // A different one changes it, and a later ABI back to the first changes it again.
    let result = rig.send(Kind::Abi);
    assert!(result.applied && result.aircraft_changed);
}

// REQ: OA-NAM-043
#[test]
fn an_abi_without_field_15_in_its_field_22_cannot_be_encoded() {
    let mut abi = message(Kind::Abi, 1);
    abi.f22
        .retain(|amendment| !matches!(amendment.data, AmendData::F15(_)));
    assert!(
        encode(&abi).is_err(),
        "Table 9 requires Field 15 in Field 22"
    );
}

// REQ: OA-NAM-043
#[test]
fn an_abi_with_a_route_that_does_not_resolve_changes_nothing() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    assert!(rig.send(Kind::Est).applied);
    let plans = rig.runtime.plans.clone();
    let held = rig.estimate();
    let aircraft = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN);
    let mut bad = message(Kind::Abi, 3);
    bad.f22
        .iter_mut()
        .find_map(|amendment| match &mut amendment.data {
            AmendData::F15(field) => Some(field),
            _ => None,
        })
        .expect("ABI Field 15")
        .route = vec!["FIXA".into(), "MISSING".into()];
    let result = rig.send_message(bad);
    assert!(!result.applied);
    assert_eq!(result.reply.header.kind, Kind::Lrm);
    assert!(rig.unchanged_since(&plans, 1));
    assert_eq!(rig.estimate(), held);
    assert_eq!(nam_flight_aircraft(&rig.runtime, rig.key(), PLAN), aircraft);
}

// REQ: OA-NAM-043
#[test]
fn an_abi_naming_another_callsign_or_airport_is_refused_with_its_own_code_and_changes_nothing() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let plans = rig.runtime.plans.clone();
    let aircraft = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN);
    type Case = (fn(&mut Message), NamFlightReject, u8);
    let cases: [Case; 3] = [
        (
            |abi| {
                abi.f07 = Some(model::Field07 {
                    ident: model::Ident::Acid("N54321".into()),
                    ssr: None,
                })
            },
            NamFlightReject::CallsignMismatch,
            6,
        ),
        (
            |abi| abi.f13.as_mut().expect("Field 13").aerodrome = Aerodrome(*b"KCCC"),
            NamFlightReject::AirportMismatch(MismatchField::Departure),
            18,
        ),
        (
            |abi| abi.f16.as_mut().expect("Field 16").aerodrome = Aerodrome(*b"KCCC"),
            NamFlightReject::AirportMismatch(MismatchField::Destination),
            19,
        ),
    ];
    for (change, reason, code) in cases {
        let mut abi = message(Kind::Abi, 2);
        change(&mut abi);
        let result = rig.send_message(abi);
        assert!(!result.applied);
        assert_eq!(result.rejection, Some(reason));
        assert_eq!(result.reply.header.kind, Kind::Lrm);
        assert_eq!(lrm_code(&result), code);
        assert!(!result.aircraft_changed);
        assert!(rig.unchanged_since(&plans, 1));
        assert_eq!(nam_flight_aircraft(&rig.runtime, rig.key(), PLAN), aircraft);
        assert_eq!(rig.estimate(), None);
    }
    // An ABI for a plan not held is `UnknownPlan`.
    let mut empty = Rig::new();
    let result = empty.send(Kind::Abi);
    assert_eq!(result.rejection, Some(NamFlightReject::UnknownPlan));
}

// REQ: OA-NAM-043
#[test]
fn an_abi_after_a_transfer_has_begun_is_refused_counted_and_changes_nothing() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    assert_eq!(nam_flight_abi_refused_after_transfer(&rig.runtime), 0);
    // Before the transfer the ABI is accepted.
    assert!(rig.send(Kind::Abi).applied);
    assert_eq!(nam_flight_abi_refused_after_transfer(&rig.runtime), 0);
    rig.runtime.plans[0].transfer = true;
    let plans = rig.runtime.plans.clone();
    let revisions = rig.routes.revisions.len();
    let estimate = rig.estimate();
    let aircraft = nam_flight_aircraft(&rig.runtime, rig.key(), PLAN);
    for count in 1..=2u64 {
        let result = rig.send(Kind::Abi);
        assert!(!result.applied);
        assert_eq!(result.rejection, Some(NamFlightReject::AbiAfterTransfer));
        assert_eq!(result.reply.header.kind, Kind::Lrm);
        assert_eq!(lrm_code(&result), 62);
        assert_eq!(nam_flight_abi_refused_after_transfer(&rig.runtime), count);
        assert!(rig.unchanged_since(&plans, revisions));
        assert_eq!(rig.estimate(), estimate);
        assert_eq!(nam_flight_aircraft(&rig.runtime, rig.key(), PLAN), aircraft);
    }
    // Only an ABI is refused: an EST and a MOD still apply to the plan, and are not counted.
    assert!(rig.send(Kind::Est).applied);
    assert!(rig.send(Kind::Mod).applied);
    assert_eq!(nam_flight_abi_refused_after_transfer(&rig.runtime), 2);
}

// REQ: OA-NAM-043
#[test]
fn an_abi_for_a_flight_with_a_handoff_open_in_the_flight_table_is_refused_and_counted() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let key = rig.key();
    for (sequence, operation) in [
        (
            1_000,
            FlightOperation::SetOwnerByKey {
                key,
                unit: *b"KZMP4200",
            },
        ),
        (
            1_001,
            FlightOperation::HandoffByKey {
                key,
                operation: crate::HandoffOperation::Offer,
                from_unit: *b"KZMP4200",
                to_unit: *b"CZWG1A00",
            },
        ),
    ] {
        let event = NormalizedEvent {
            receipt_ns: 5_000_000_000,
            input_receipt_ns: 5_000_000_000,
            source_ns: 5_000_000_000,
            sequence,
            source: crate::input::SourceKind::Flight,
            source_message_id: None,
            identity: crate::input::Identity {
                flight_gufi: 0,
                aircraft_address: 0,
            },
            centre: *b"KZMP",
            kind: crate::input::EventKind::Flight(operation),
        };
        crate::flight::flight_apply_event(&mut rig.flights, &event).expect("seeded");
    }
    assert!(crate::flight::flight_open_handoff(&rig.flights, &key).is_some());
    assert!(!rig.runtime.plans[0].transfer, "the feed left no mark");
    let result = rig.send(Kind::Abi);
    assert_eq!(result.rejection, Some(NamFlightReject::AbiAfterTransfer));
    assert_eq!(nam_flight_abi_refused_after_transfer(&rig.runtime), 1);
}

// REQ: OA-NAM-043
#[test]
fn the_count_of_abi_refusals_is_copied_at_a_checkpoint() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    rig.runtime.plans[0].transfer = true;
    assert!(!rig.send(Kind::Abi).applied);
    let copy = checkpoint_clone(&rig.runtime).expect("checkpoint");
    assert_eq!(nam_flight_abi_refused_after_transfer(&copy), 1);
    assert_eq!(copy.plans, rig.runtime.plans);
}
