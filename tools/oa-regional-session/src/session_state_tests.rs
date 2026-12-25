//! What the file holds and refuses. The proof that a session read from it goes on as the one
//! written is in `session_state_proof_tests.rs`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::alert_control::AlertControlRequest;
use crate::runtime::presentation_state::tests::{enter, follow, grow, history, report, WRITTEN_AT};
use crate::runtime::regional_accept_report;
use crate::runtime::transaction_tests::alert_control_tests::{chained, step_emergency, Fixture};

const S: i64 = 1_000_000_000;
const TAKEN_AT: i64 = 60;
const PAIR: u32 = 0x00ac_0002;
const SQUAWKS: [(u32, u16); 2] = [(0, 0o7700), (2, 0o7600)];

fn state_with(runtime: &RegionalRuntime, beside: &Beside) -> Vec<u8> {
    encode(runtime, beside, Position::default()).expect("a state")
}

fn state_of(runtime: &RegionalRuntime) -> Vec<u8> {
    state_with(runtime, &Beside::default())
}

fn load(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<Beside, StateFault> {
    decode(bytes, runtime, &mut InputSide::none(), &|_| true).map(|(beside, _)| beside)
}

fn step(f: &mut Fixture, second: i64) -> Vec<u8> {
    step_emergency(&mut f.runtime, second, &SQUAWKS, &[]);
    let made = report(&mut f.runtime);
    regional_accept_report(&mut f.runtime, &made).expect("taken");
    made
}

/// The session at the cutoff the state is taken at.
fn at_the_cutoff() -> Fixture {
    let (mut f, _) = history();
    for second in WRITTEN_AT + 1..=TAKEN_AT {
        if second == 30 {
            let request = AlertControlRequest::PairSuppress {
                addr_a: PAIR,
                addr_b: PAIR + 1,
                duration_ns: 60 * S,
            };
            enter(&mut f, second - 1, request);
        }
        step(&mut f, second);
    }
    follow(&mut f.runtime, *b"ABC101\0\0");
    f
}

// Derivation: a new session, as a standby makes one, takes the whole file and writes it again the
// same, with what stands beside the runtime. A frame, alert starts and sounds grown past their
// first room are taken too: what the writer accepts, the reader of the same profile takes.
// REQ: OA-REG-156
#[test]
fn a_new_session_takes_every_part_the_writer_wrote() {
    let mut a = at_the_cutoff();
    grow(&mut a.runtime);
    let release = oa_audit_core::Checkpoint {
        count: 4,
        tail: [9; 32],
    };
    oa_quarantine::queue_set_release_checkpoint(&mut a.runtime.quarantine_queue, release);
    let beside = Beside {
        behind_shown: Some(3),
        quarantine: Some(oa_audit_core::genesis()),
        ..Beside::default()
    };
    let position = Position {
        file: 7,
        next_sequence: 901,
        tail: [5; 32],
    };
    let taken = encode(&a.runtime, &beside, position).expect("a state");
    let mut fresh = chained();
    // The frame here is grown far past what a display holds rows for, so this reader draws none.
    fresh.runtime.profile.surveillance.render_scope = false;
    let mut side = InputSide::none();
    let held = |at: &Position| *at == position;
    let (read, at) = decode(&taken, &mut fresh.runtime, &mut side, &held).expect("read");
    assert_eq!(at, position);
    assert_eq!(read.behind_shown, Some(3));
    assert_eq!(side.quarantine_chain, Some(oa_audit_core::genesis()));
    let queue = &fresh.runtime.quarantine_queue;
    assert_eq!(oa_quarantine::queue_release_checkpoint(queue), release);
    assert_eq!(encode(&fresh.runtime, &read, at).expect("again"), taken);
}

// Derivation: of the records offered, the two settings are kept; the console row is no setup and
// the refused setting changed nothing. A new session is given them by the state and keeps the same
// ones. A digest of a file this session was not given is refused.
// REQ: OA-REG-156
#[test]
fn the_setup_records_are_kept_and_applied_to_a_new_session() {
    let separation = LogInput::SeparationSettings(Default::default());
    let rules = LogInput::SessionRules {
        number: crate::session_rules::PRESENT,
    };
    let done = Evidence::Done(String::new());
    let mut beside = Beside::default();
    for input in [&rules, &separation, &LogInput::Console("RNG 40".to_owned())] {
        beside.setup.note(input, &done).expect("kept");
    }
    let refused = Evidence::Refused(String::new());
    beside.setup.note(&separation, &refused).expect("nothing");
    assert_eq!(beside.setup.count, 2);
    // The written session has taken them: the state holds what they made, as well as them.
    let mut written = chained();
    for input in [&rules, &separation] {
        crate::input_log::apply_input(&mut written.runtime, input);
    }
    let taken = state_with(&written.runtime, &beside);
    let mut fresh = chained();
    let read = load(&mut fresh.runtime, &taken).expect("read");
    assert_eq!(read.setup, beside.setup);
    assert_eq!(
        crate::runtime::regional_rules(&fresh.runtime).named,
        crate::session_rules::PRESENT
    );
    let bank = LogInput::CodeBank { sha256: [7; 32] };
    beside.setup.note(&bank, &done).expect("kept");
    let taken = state_with(&chained().runtime, &beside);
    assert!(matches!(
        load(&mut chained().runtime, &taken),
        Err(StateFault::Setup(_))
    ));
}

// Derivation: a session with a kind of state no part writes, and one that has failed, are refused
// by name, so that the session hears of it while it runs and no failed one is read back.
// REQ: OA-REG-156
#[test]
fn a_session_with_no_state_to_give_is_refused_by_name() {
    let mut f = chained();
    let refused = |runtime: &RegionalRuntime, beside: &Beside| {
        encode(runtime, beside, Position::default()).unwrap_err()
    };
    let mut beside = Beside::default();
    beside.setup.nam = true;
    assert_eq!(refused(&f.runtime, &beside), "NAM peer session");
    f.runtime.failed = true;
    assert_eq!(refused(&f.runtime, &Beside::default()), "failed session");
}

/// `state` with the byte at `at` set to `value` and sealed again, as another program's would be.
fn resealed(state: &[u8], at: usize, value: u8) -> Vec<u8> {
    let mut body = state[..state.len() - DIGEST].to_vec();
    body[at] = value;
    sealed(body)
}

// Derivation: each row spoils one thing and is refused by its name, and the session is as it was.
// REQ: OA-REG-156
#[test]
fn a_state_that_is_not_this_sessions_is_refused_by_name_and_changes_nothing() {
    let a = at_the_cutoff();
    let good = state_of(&a.runtime);
    let end = good.len();
    let mut altered = good.clone();
    altered[end / 2] ^= 1;
    let longer = [good.clone(), vec![0]].concat();
    let version = STATE_VERSION.to_le_bytes()[0] + 1;
    let rules = crate::session_rules::PRESENT.to_le_bytes()[0] + 1;
    let cases = [
        (good[..end - 1].to_vec(), StateFault::Torn),
        (good[..4].to_vec(), StateFault::Torn),
        (altered, StateFault::Altered),
        (longer, StateFault::Altered),
        (resealed(&good, 0, b'X'), StateFault::Altered),
        (
            resealed(&good, 16, version),
            StateFault::Version(STATE_VERSION + 1),
        ),
        (
            resealed(&good, 18, rules),
            StateFault::Rules(crate::session_rules::PRESENT + 1),
        ),
        (resealed(&good, 20, good[20] ^ 1), StateFault::Adaptation),
        (resealed(&good, 52, 1), StateFault::Package),
        (resealed(&good, 85, 1), StateFault::Mode),
    ];
    let mut b = chained();
    let held = state_of(&b.runtime);
    for (bytes, fault) in cases {
        assert_eq!(load(&mut b.runtime, &bytes).map(drop), Err(fault));
        assert_eq!(state_of(&b.runtime), held);
    }
    let nowhere = decode(&good, &mut b.runtime, &mut InputSide::none(), &|_| false);
    assert_eq!(nowhere.map(drop), Err(StateFault::Position));
    assert_eq!(state_of(&b.runtime), held);
}

// Derivation: the bytes of a fixed state are the format. If they move, change STATE_VERSION by
// hand and set the digest here: a state of the old form is then refused and the log replayed.
// REQ: OA-REG-156
#[test]
fn the_bytes_of_a_fixed_state_have_not_moved_without_the_version() {
    assert_eq!(STATE_VERSION, 1);
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(&state_of(&chained().runtime)));
    assert_eq!(
        digest, "b0cc86f3c3dd26203b144aebdf3068213adce2a292b8e76d046b4f748d561baf",
        "the bytes of a state moved: see above"
    );
}
