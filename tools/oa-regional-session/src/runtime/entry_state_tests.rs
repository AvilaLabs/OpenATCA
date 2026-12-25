//! A session with a controller signed in and entries waiting, read back and taken further
//! (OA-REG-152). The entry chain is deferred, so no step calls on a chain's file: the test gives
//! the writer's receipts itself.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::entry_pending::PendingEntries;
use crate::runtime::state_part::{flight_state_decode, flight_state_encode};
use crate::runtime::{
    regional_apply_entry_result, regional_enable_signin, regional_flush_chain, regional_new,
    regional_note_receipts, regional_select, regional_set_entry_audit, regional_signin_deferred,
    regional_signin_holder, regional_step, Admitted, RegionalFrame,
};
use crate::signin::{SignInCommand, SignInRequest};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;

const S: i64 = 1_000_000_000;
const ADDRESS: u32 = 0x00ab_c101;
const PLAN: &str = "PLAN00000001";
const ALPHA: [u8; 8] = *b"ALPHA\0\0\0";
const BRAVO: [u8; 8] = *b"BRAVO\0\0\0";

/// A session as a run makes it: its controllers, its chain and its deferral.
pub(in crate::runtime::state_part) fn runtime() -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let view = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    let sha = oa_sha256::sha256(&bytes);
    let mut runtime = regional_new(model, sha, *b"ZAU1", view).unwrap();
    let registry = crate::signin::parse_registry(b"controller ALPHA\ncontroller BRAVO\n").unwrap();
    regional_enable_signin(&mut runtime, &registry).unwrap();
    regional_set_entry_audit(
        &mut runtime,
        crate::alert_control::AlertControlAudit {
            audit_log: std::path::PathBuf::from("no-file-is-called-on"),
            checkpoint: oa_audit_core::genesis(),
            registry: crate::entry_audit::local_unit_registry().unwrap(),
        },
    );
    runtime.pending_entries = Some(PendingEntries::new());
    runtime
}

/// One cutoff at `second` with the flight-data rows `bodies`, and a position when `seen`.
pub(in crate::runtime::state_part) fn step(
    runtime: &mut RegionalRuntime,
    second: i64,
    seen: bool,
    bodies: &[String],
) -> RegionalFrame {
    let t = second * S;
    let mut rows = Vec::new();
    if seen {
        rows.push(format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\t{ADDRESS:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB",
            second * 100,
            0
        ));
    }
    for (at, body) in (1..).zip(bodies) {
        rows.push(format!(
            "v1\t{t}\t{t}\t{}\tFLIGHT\t{:032X}\t{ADDRESS:06X}\tZAU1\t{body}",
            second * 100 + at,
            0x1234
        ));
    }
    let mut events: Vec<_> = rows
        .iter()
        .map(|line| crate::test_texts::parse(line).unwrap())
        .collect();
    let batch = ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: t,
        source_clock_regressions: 0,
        events,
    };
    regional_step(runtime, &batch).unwrap()
}

fn sign(runtime: &mut RegionalRuntime, unit: u64, second: i64, request: SignInRequest) -> String {
    let command = SignInCommand {
        principal: unit,
        time_ns: second * S,
        request,
    };
    match regional_signin_deferred(runtime, &command) {
        Admitted::Done(result) => format!("{result:?}"),
        Admitted::Waiting(ticket) => format!("waiting {ticket}"),
    }
}

fn sign_in(controller: [u8; 8]) -> SignInRequest {
    SignInRequest::SignIn {
        controller,
        restore: None,
    }
}

/// Writes what is queued onto the chain and lets every recorded entry take effect, saying what
/// each came to.
pub(in crate::runtime::state_part) fn settle(runtime: &mut RegionalRuntime) -> Vec<String> {
    let mut said = Vec::new();
    loop {
        let records = runtime.pending_entries.as_ref().unwrap().outbox_len();
        if records > 0 {
            let at = runtime.entry_audit.as_ref().unwrap().checkpoint.count;
            let receipts = (1..=records as u64)
                .map(|n| {
                    Some(oa_audit_core::Checkpoint {
                        count: at + n,
                        tail: [1; 32],
                    })
                })
                .collect();
            regional_note_receipts(runtime, receipts);
            for done in regional_flush_chain(runtime, records, 0).unwrap() {
                said.push(done.result);
            }
        }
        let oldest = runtime.pending_entries.as_ref().unwrap().oldest();
        let Some(ticket) = oldest.map(|entry| entry.ticket) else {
            return said;
        };
        said.push(regional_apply_entry_result(runtime, ticket).unwrap());
    }
}

/// A flight owned by a sector, its track selected, ALPHA signed in at position 1, and waiting: a
/// sign-in of BRAVO at position 2 and a point-out request of the flight.
fn original() -> RegionalRuntime {
    let mut runtime = runtime();
    let flight = [
        format!("FLIGHT\tPLAN\t{PLAN}\t2"),
        "FLIGHT\tADDRESS".to_owned(),
        "FLIGHT\tASSIGNED\t12000".to_owned(),
        "FLIGHT\tOWNER\tSECTOR1".to_owned(),
    ];
    step(&mut runtime, 1, true, &flight);
    let identity = ["FLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-".to_owned()];
    let frame = step(&mut runtime, 2, true, &identity);
    let view = frame.controller_views[0];
    regional_select(&mut runtime, ADDRESS, view.generation, Some(view.identity)).unwrap();
    sign(&mut runtime, 1, 2, sign_in(ALPHA));
    settle(&mut runtime);
    assert_eq!(regional_signin_holder(&runtime, 1), Some(ALPHA));
    let request = format!(
        "COMMAND\t{PLAN}\t{}\t{}\t1\tPO_REQUEST\t2",
        view.generation, frame.sequence
    );
    step(&mut runtime, 3, true, &[request]);
    let waiting = sign(&mut runtime, 2, 3, sign_in(BRAVO));
    assert!(waiting.starts_with("waiting"), "{waiting}");
    assert_eq!(runtime.pending_entries.as_ref().unwrap().len(), 2);
    runtime
}

pub(in crate::runtime::state_part) fn written(runtime: &RegionalRuntime) -> Vec<u8> {
    let mut enc = Enc::new();
    flight_state_encode(runtime, &mut enc).unwrap();
    enc.bytes
}

pub(in crate::runtime::state_part) fn read(
    into: &mut RegionalRuntime,
    bytes: &[u8],
) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    flight_state_decode(into, &mut dec)?;
    dec.finish()
}

fn said(runtime: &RegionalRuntime, frame: &RegionalFrame) -> String {
    let pending = runtime.pending_entries.as_ref().unwrap();
    format!(
        "{:?}\n{:?}\n{:?}\n{:?} {:?}\n{} {}\n{:?}",
        frame.flight_operations,
        frame.flights,
        frame.flight_data,
        regional_signin_holder(runtime, 1),
        regional_signin_holder(runtime, 2),
        pending.len(),
        pending.outbox_len(),
        crate::flight::flight_pointouts(&runtime.flights),
    )
}

/// What is done before the cutoff numbered `n` of those that follow, and what it came to.
fn entry_at(runtime: &mut RegionalRuntime, n: i64, second: i64) -> Vec<String> {
    match n {
        0 => settle(runtime),
        // BRAVO is at position 2: a second sign-in at the held position 1 is refused.
        5 => vec![sign(runtime, 1, second, sign_in(BRAVO))],
        6 | 12 => settle(runtime),
        10 => vec![sign(runtime, 1, second, SignInRequest::SignOut)],
        _ => Vec::new(),
    }
}

// REQ: OA-REG-152
#[test]
fn a_session_with_waiting_entries_read_back_answers_each_once_and_says_the_same() {
    let mut live = original();
    let bytes = written(&live);
    let mut back = runtime();
    read(&mut back, &bytes).unwrap();
    assert_eq!(written(&back), bytes);
    // The chain's position is the state file's to carry.
    back.entry_audit.as_mut().unwrap().checkpoint = live.entry_audit.as_ref().unwrap().checkpoint;
    // Far enough apart that the tracks, which these bytes do not hold, are dropped in the end.
    for n in 0..40 {
        let second = 10 + 3 * n;
        let done = entry_at(&mut live, n, second);
        assert_eq!(entry_at(&mut back, n, second), done, "entries at {n}");
        if n == 0 {
            // The point-out request and BRAVO's sign-in, each answered.
            assert!(done.iter().any(|text| text == "ACCEPTED"), "{done:?}");
            assert_eq!(regional_signin_holder(&live, 2), Some(BRAVO));
            assert!(live.pending_entries.as_ref().unwrap().is_empty());
        }
        if n == 5 {
            assert!(done[0].starts_with("Err"), "{done:?}");
        }
        let frame = step(&mut live, second, false, &[]);
        let expected = said(&live, &frame);
        let frame = step(&mut back, second, false, &[]);
        assert_eq!(said(&back, &frame), expected, "cutoff {n}");
    }
    assert_eq!(regional_signin_holder(&live, 1), None);
    assert!(live.pending_entries.as_ref().unwrap().is_empty());
    // The one thing kept here that the last cutoff read from the surveillance: the live session had
    // feeds that went silent, the one read back never had any.
    back.last_automation = live.last_automation;
    assert_eq!(written(&back), written(&live));
}

// REQ: OA-REG-152
#[test]
fn bytes_of_entries_that_do_not_fit_the_session_are_refused_by_field() {
    let bytes = written(&original());
    let refused = |change: fn(&mut RegionalRuntime)| {
        let mut into = runtime();
        change(&mut into);
        read(&mut into, &bytes).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(refused(|r| r.signin = None), field("signin"));
    assert_eq!(
        refused(|r| r.pending_entries = None),
        field("pending_entries")
    );
    assert_eq!(
        refused(|r| {
            let other = crate::signin::parse_registry(b"controller ALPHA\n").unwrap();
            r.signin = None;
            regional_enable_signin(r, &other).unwrap();
        }),
        field("signin.config")
    );
    let changed = |change: fn(&mut RegionalRuntime)| {
        let mut live = original();
        change(&mut live);
        read(&mut runtime(), &written(&live)).unwrap_err()
    };
    let too_many = |r: &mut RegionalRuntime| {
        let row = r.observed[0];
        r.observed
            .resize(r.profile.surveillance.max_tracks + 1, row);
    };
    assert_eq!(changed(too_many), field("observed"));
}
