//! The interaction state as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::core::interaction::{
    enqueue_intent, note_undo_context, select_target, take_arm, InteractionResult, TargetView,
};

/// A state with a selection, a queued command, an undo record and a pending take.
fn original() -> InteractionState {
    let identity = FlightIdentity {
        gufi: [1; 16],
        aircraft_address: 0xabc101,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    };
    let views = [TargetView {
        address: 0xabc101,
        generation: 3,
        identity_claims: 1,
        identity_present: 1,
        reserved: 0,
        identity,
    }];
    let mut state = interaction_new();
    let applied = select_target(&mut state, &views, 7, 0xabc101, 3, Some(identity));
    assert_eq!(applied, InteractionResult::Applied);
    let queued = enqueue_intent(&mut state, &views, 7, 1, 1_000, Intent::OfferHandoff(2));
    assert_eq!(queued, InteractionResult::Applied);
    state.undo = Some(UndoRecord {
        identity,
        intent: Intent::SetAssignedAltitude(12_000),
        prior: Prior::Altitude(11_000),
        actor_unit: 0,
        input_sequence: 9,
        time_micros: 900,
        evidence: 0,
    });
    note_undo_context(&mut state, 9, 1, 0x55);
    take_arm(&mut state, identity, 3, 2, 1_100);
    state
}

fn written(state: &InteractionState) -> Vec<u8> {
    let mut enc = Enc::new();
    interaction_encode(state, &mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<InteractionState, CodecError> {
    let mut dec = Dec::new(bytes);
    let mut state = interaction_new();
    interaction_decode(&mut state, &mut dec)?;
    dec.finish()?;
    Ok(state)
}

// REQ: OA-REG-152
#[test]
fn the_interaction_state_read_back_is_the_one_written() {
    for state in [interaction_new(), original()] {
        let back = read(&written(&state)).unwrap();
        assert_eq!(back, state);
        assert_eq!(written(&back), written(&state));
    }
}

// REQ: OA-REG-152
#[test]
fn bytes_that_are_no_interaction_state_are_refused_by_field() {
    let bytes = written(&original());
    assert_eq!(read(&bytes[..bytes.len() - 1]), Err(CodecError::Truncated));
    let mut long_queue = interaction_new();
    long_queue.queue_len = 33;
    // The writer stops at the capacity; the reader refuses the length.
    assert_eq!(
        read(&written(&long_queue)),
        Err(CodecError::BadValue("interaction.queue"))
    );
    // The selection kind follows three numbers and the identity's flag.
    let mut bad = written(&interaction_new());
    bad[13] = 9;
    assert_eq!(read(&bad), Err(CodecError::UnknownTag("selection", 9)));
}

// Derivation: every kind of intent, prior value, selection and outcome has a tag of its own, and the
// first tag past the last is none.
// REQ: OA-REG-152
#[test]
fn every_kind_is_read_back_as_itself_and_an_unknown_tag_is_refused() {
    let intents = [
        Intent::SetAssignedAltitude(-1),
        Intent::ClearAssignedAltitude,
        Intent::SetInterimAltitude(9_000),
        Intent::ClearInterimAltitude,
        Intent::OfferHandoff(1),
        Intent::AcceptHandoff(2),
        Intent::TakeHandoff(3),
        Intent::CancelHandoff(4),
        Intent::RequestPointOut(5),
        Intent::ApprovePointOut(6),
        Intent::RefusePointOut(7),
        Intent::CancelPointOut(u32::MAX),
        Intent::UndoLast,
    ];
    for intent in intents {
        let mut enc = Enc::new();
        intent_encode(intent, &mut enc);
        assert_eq!(intent_decode(&mut Dec::new(&enc.bytes)), Ok(intent));
    }
    for prior in [
        Prior::None,
        Prior::Altitude(-1),
        Prior::Unit(u32::MAX),
        Prior::Other,
    ] {
        let mut enc = Enc::new();
        prior_encode(prior, &mut enc);
        assert_eq!(prior_decode(&mut Dec::new(&enc.bytes)), Ok(prior));
    }
    let past = |tag| [tag, 0, 0, 0, 0];
    assert_eq!(
        intent_decode(&mut Dec::new(&past(13))),
        Err(CodecError::UnknownTag("intent", 13))
    );
    assert_eq!(
        prior_decode(&mut Dec::new(&past(4))),
        Err(CodecError::UnknownTag("prior", 4))
    );
    let mut state = interaction_new();
    for kind in [
        SelectionKind::None,
        SelectionKind::RawTrack,
        SelectionKind::BoundFlight,
    ] {
        state.selection_kind = kind;
        assert_eq!(read(&written(&state)).unwrap().selection_kind, kind);
    }
    let mut at = Vec::new();
    for outcome in [
        CommandOutcome::None,
        CommandOutcome::Pending,
        CommandOutcome::Accepted,
        CommandOutcome::Refused,
        CommandOutcome::Stale,
    ] {
        state.last_outcome = outcome;
        at.push(written(&state));
        assert_eq!(read(&at[at.len() - 1]).unwrap().last_outcome, outcome);
    }
    // The one byte that differs between two outcomes is the outcome's.
    let place = (0..at[0].len()).find(|n| at[0][*n] != at[1][*n]).unwrap();
    at[0][place] = 5;
    assert_eq!(
        read(&at[0]),
        Err(CodecError::UnknownTag("command outcome", 5))
    );
}
