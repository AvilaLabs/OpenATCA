//! The holds on the session: the order of refusals, the audit record before the effect, the
//! flight numbers, a flight that has gone, the due list and the log form.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::alert_control::AlertControlAudit;
use crate::holds::{
    next_time_of_day, refusal_text, HoldCommand, HoldFields, HoldReceipt, HoldRefusal, HoldRequest,
    HoldSession, NOT_CONFIGURED,
};
use crate::input_log::{encode_input, LogInput};
use oa_flight::{key_gufi, FlightKey};
use oa_hold::{Config, Efc, Leg, Refusal, Turn, REFUSALS};
use std::cell::RefCell;

const S: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\tmonitor\n";

/// The family's run on the chain itself; what the chain did not take is another file's concern.
fn run(
    session: &mut Option<Box<HoldSession>>,
    clock_ns: Option<i64>,
    lookup: crate::holds::FlightLookup<'_>,
    audit: &mut AlertControlAudit,
    cmd: &HoldCommand,
) -> Result<HoldReceipt, HoldRefusal> {
    crate::holds::run(session, clock_ns, lookup, audit, cmd, &mut 0)
}

fn config() -> Config {
    Config {
        efc_warn_ns: 600 * S,
        max_efc_ahead_ns: 7200 * S,
    }
}

fn audit(tag: &str) -> AlertControlAudit {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("oa-holds-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(REGISTRY).unwrap(),
    }
}

fn fields(efc: Efc) -> HoldFields {
    HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 270,
        turn: Turn::Right,
        leg: Leg::TimeS(60),
        altitude_ft: Some(5000),
        efc,
    }
}

fn cmd(time_s: i64, request: HoldRequest) -> HoldCommand {
    HoldCommand {
        principal: 1,
        time_ns: time_s * S,
        request,
    }
}

fn enter(flight: FlightKey, time_s: i64, efc: Efc) -> HoldCommand {
    cmd(
        time_s,
        HoldRequest::Enter {
            flight,
            fields: fields(efc),
        },
    )
}

/// The flights the flight table "holds" in a test.
struct Present(RefCell<Vec<u128>>);

impl Present {
    fn lookup(&self) -> impl Fn(&FlightKey) -> Option<[u8; 8]> + '_ {
        move |k| self.0.borrow().contains(&k.gufi).then_some(*b"ABC101\0\0")
    }
}

fn count_records(audit: &AlertControlAudit) -> u64 {
    audit.checkpoint.count
}

// REQ: OA-FLT-061
#[test]
fn without_limits_every_command_is_refused_with_its_words_and_audited() {
    let mut a = audit("none");
    let present = Present(RefCell::new(vec![1]));
    let mut session: Option<Box<HoldSession>> = None;
    let refusal = run(
        &mut session,
        None,
        &present.lookup(),
        &mut a,
        &enter(key_gufi(1), 10, Efc::NotStated),
    )
    .unwrap_err();
    assert_eq!(
        refusal.reason,
        "hold limits not configured; start with --hold-efc-warn-s and --hold-max-efc-ahead-s"
    );
    assert_eq!(refusal.reason, NOT_CONFIGURED);
    assert!(refusal.audited);
    assert_eq!(count_records(&a), 1);
    assert!(session.is_none(), "nothing is reserved without limits");
}

// REQ: OA-FLT-061
#[test]
fn the_unaudited_refusals_name_their_reason_and_write_no_record() {
    let mut a = audit("unaudited");
    let present = Present(RefCell::new(vec![1]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    let mut go = |c: HoldCommand| run(&mut session, None, &present.lookup(), &mut a, &c);
    let mut zero = enter(key_gufi(1), 10, Efc::NotStated);
    zero.principal = 0;
    assert_eq!(
        go(zero).unwrap_err().reason,
        "audit principal and timestamp must be positive; REPORT TO TECHNICIAN"
    );
    let mut no_time = enter(key_gufi(1), 10, Efc::NotStated);
    no_time.time_ns = 0;
    assert_eq!(
        go(no_time).unwrap_err().reason,
        "audit principal and timestamp must be positive; REPORT TO TECHNICIAN"
    );
    let mut monitor = enter(key_gufi(1), 10, Efc::NotStated);
    monitor.principal = 2;
    assert!(go(monitor)
        .unwrap_err()
        .reason
        .starts_with("hold principal refused"));
    let mut unknown = enter(key_gufi(1), 10, Efc::NotStated);
    unknown.principal = 77;
    let refusal = go(unknown).unwrap_err();
    assert!(refusal.reason.starts_with("hold principal refused"));
    assert!(!refusal.audited);
    assert_eq!(count_records(&a), 0);
}

// Derivation: an enter is taken at 10 s, so a time of 9 s is before the session clock of 10 s and
// is refused, while 10 s itself is not. Each refusal is audited as refused and changes nothing.
// REQ: OA-FLT-061
#[test]
fn a_command_before_the_session_clock_is_refused_and_one_at_it_is_taken() {
    let mut a = audit("clock");
    let present = Present(RefCell::new(vec![1]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    let before = run(
        &mut session,
        Some(10 * S),
        &present.lookup(),
        &mut a,
        &enter(key_gufi(1), 9, Efc::NotStated),
    )
    .unwrap_err();
    assert_eq!(
        before.reason,
        "the command is dated before the session clock; REPORT TO TECHNICIAN"
    );
    assert!(before.audited);
    assert!(session.as_ref().unwrap().is_empty());
    let ok = run(
        &mut session,
        Some(10 * S),
        &present.lookup(),
        &mut a,
        &enter(key_gufi(1), 10, Efc::NotStated),
    )
    .unwrap();
    assert_eq!((ok.handle, ok.version, ok.audit_sequence), (1, 1, 2));
    assert_eq!(count_records(&a), 2);
}

// Derivation: the flight numbers count from 1 and are never given twice. Flight A is entered (1),
// cancelled, and entered again: it gets 2, not 1. B, entered between, has 2 until then, so the
// order of the numbers is the order of entry.
// REQ: OA-FLT-061
#[test]
fn flight_numbers_are_never_reused_and_a_stale_cancel_is_refused() {
    let mut a = audit("handles");
    let present = Present(RefCell::new(vec![1, 2]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    let mut go = |c: HoldCommand| run(&mut session, None, &present.lookup(), &mut a, &c);
    let first = go(enter(key_gufi(1), 10, Efc::NotStated)).unwrap();
    assert_eq!((first.handle, first.version), (1, 1));
    let b = go(enter(key_gufi(2), 11, Efc::NotStated)).unwrap();
    assert_eq!((b.handle, b.version), (2, 2));
    let cancel = go(cmd(
        12,
        HoldRequest::Cancel {
            flight: key_gufi(1),
            version: 1,
        },
    ))
    .unwrap();
    assert_eq!(cancel.op, oa_hold::AuditOp::Cancel);
    let again = go(enter(key_gufi(1), 13, Efc::NotStated)).unwrap();
    assert_eq!((again.handle, again.version), (3, 3));
    // The version the controller held before the cancel no longer fits the new hold.
    let stale = go(cmd(
        14,
        HoldRequest::Cancel {
            flight: key_gufi(1),
            version: 1,
        },
    ))
    .unwrap_err();
    assert_eq!(stale.reason, refusal_text(Refusal::StaleVersion));
    assert!(stale.audited);
    // A flight with no hold is named, not guessed.
    let none = go(cmd(
        15,
        HoldRequest::Cancel {
            flight: key_gufi(9),
            version: 1,
        },
    ))
    .unwrap_err();
    assert_eq!(none.reason, "the flight has no hold; enter the hold first");
    // A flight the flight table does not hold cannot be entered.
    let missing = go(enter(key_gufi(9), 16, Efc::NotStated)).unwrap_err();
    assert_eq!(missing.reason, "the flight is not in the flight table");
}

// REQ: OA-FLT-061
#[test]
fn a_refusal_changes_no_hold_and_an_accepted_command_changes_what_it_names() {
    let mut a = audit("refuse");
    let present = Present(RefCell::new(vec![1]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    let mut go = |c: HoldCommand| run(&mut session, None, &present.lookup(), &mut a, &c);
    go(enter(key_gufi(1), 10, Efc::At(100 * S))).unwrap();
    // One second past the limit ahead of 7,200 s, and exactly at it.
    let far = go(cmd(
        11,
        HoldRequest::ReviseEfc {
            flight: key_gufi(1),
            version: 1,
            efc_ns: (11 + 7200) * S + 1,
        },
    ))
    .unwrap_err();
    assert_eq!(far.reason, refusal_text(Refusal::EfcTooFarAhead));
    let at_limit = go(cmd(
        11,
        HoldRequest::ReviseEfc {
            flight: key_gufi(1),
            version: 1,
            efc_ns: (11 + 7200) * S,
        },
    ))
    .unwrap();
    assert_eq!(at_limit.version, 2);
    let drop = go(cmd(
        12,
        HoldRequest::Amend {
            flight: key_gufi(1),
            version: 2,
            fields: fields(Efc::NotStated),
        },
    ))
    .unwrap_err();
    assert_eq!(drop.reason, refusal_text(Refusal::EfcLostByAmend));
    let withdrawn = go(cmd(
        13,
        HoldRequest::WithdrawEfc {
            flight: key_gufi(1),
            version: 2,
        },
    ))
    .unwrap();
    assert_eq!(withdrawn.version, 3);
    let nothing = go(cmd(
        14,
        HoldRequest::WithdrawEfc {
            flight: key_gufi(1),
            version: 3,
        },
    ))
    .unwrap_err();
    assert_eq!(nothing.reason, refusal_text(Refusal::NothingToWithdraw));
    assert_eq!(session.as_ref().unwrap().version_of(&key_gufi(1)), 3);
}

// Every refusal of the library has words of its own, and no two are the same.
// REQ: OA-FLT-061
#[test]
fn every_library_refusal_has_its_own_words() {
    let mut texts: Vec<_> = REFUSALS.iter().map(|r| refusal_text(*r)).collect();
    texts.sort_unstable();
    texts.dedup();
    assert_eq!(texts.len(), REFUSALS.len());
}

// Derivation: the clock reads 12:00:00 on day 0 (43,200 s). 1200 is the same instant, which is not
// ahead, so the next day's is taken; 1201 is today's; 0000 is tomorrow's. A day is 86,400 s.
// REQ: OA-FLT-061
#[test]
fn a_time_of_day_is_the_next_one_ahead_of_the_session_clock() {
    let noon = 43_200 * S;
    assert_eq!(next_time_of_day(noon, 12, 0), Some(noon + 86_400 * S));
    assert_eq!(next_time_of_day(noon, 12, 1), Some(noon + 60 * S));
    assert_eq!(next_time_of_day(noon, 11, 59), Some(noon + 86_340 * S));
    assert_eq!(next_time_of_day(noon, 0, 0), Some(86_400 * S));
    assert_eq!(next_time_of_day(noon, 23, 59), Some(86_340 * S));
    assert_eq!(next_time_of_day(noon, 24, 0), None);
    assert_eq!(next_time_of_day(noon, 0, 60), None);
    // A clock on a later day is read the same way.
    assert_eq!(
        next_time_of_day(86_400 * S + noon, 12, 1),
        Some(86_400 * S + noon + 60 * S)
    );
}

// Derivation: three holds at 100 s: EFC at 90 s is passed, at 400 s is due within the 600 s
// warning, at 5,000 s is ahead. Listed at 100 s that is "HOLDS 3 EFC PASSED 1 DUE 1". With flight
// 3 gone from the flight table the row says one flight is gone, and the hold is still listed.
// REQ: OA-FLT-061, OA-DSP-125
#[test]
fn the_row_counts_the_holds_the_passed_efcs_the_due_ones_and_the_flights_gone() {
    let mut a = audit("row");
    let present = Present(RefCell::new(vec![1, 2, 3]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    let mut go = |c: HoldCommand, present: &Present| {
        run(&mut session, None, &present.lookup(), &mut a, &c).unwrap()
    };
    go(enter(key_gufi(1), 10, Efc::At(90 * S)), &present);
    go(enter(key_gufi(2), 11, Efc::At(400 * S)), &present);
    go(enter(key_gufi(3), 12, Efc::At(5000 * S)), &present);
    let live = session.as_ref().unwrap();
    let list = live.list(100 * S, &present.lookup()).unwrap();
    assert_eq!(list.row().as_deref(), Some("HOLDS 3 EFC PASSED 1 DUE 1"));
    assert_eq!(list.lines.len(), 3);
    assert!(list.lines[0].contains("EFC PASSED 0M"), "{:?}", list.lines);
    assert!(list.lines[1].contains("DUE 5M"), "{:?}", list.lines);
    assert!(list.lines[2].contains("EFC AHEAD"), "{:?}", list.lines);
    present.0.borrow_mut().retain(|g| *g != 3);
    let gone = live.list(100 * S, &present.lookup()).unwrap();
    assert_eq!(
        gone.row().as_deref(),
        Some("HOLDS 3 EFC PASSED 1 DUE 1 FLIGHT GONE 1")
    );
    assert!(gone.lines[2].ends_with(" FLIGHT GONE"), "{:?}", gone.lines);
    // The clock before a hold's last change is refused by the library and shown with its words.
    let early = live.list(11 * S, &present.lookup()).unwrap_err();
    assert_eq!(early, refusal_text(Refusal::NowBeforeLastChange));
    // The stack at the fix lists all three; none has an altitude of its own beyond 5,000.
    let stack = live.stack(b"KUBBS\0\0\0", &present.lookup()).unwrap();
    assert_eq!(stack.len(), 3);
    assert!(stack[0].contains("ALT 5000") && stack[0].contains("SAME ALT"));
    // No holds, no row.
    let empty = HoldSession::new(config()).unwrap();
    assert_eq!(empty.list(0, &present.lookup()).unwrap().row(), None);
}

// A hold whose flight is gone is not dropped: only a cancel by the controller removes it.
// REQ: OA-FLT-061
#[test]
fn a_hold_whose_flight_has_gone_stays_until_the_controller_cancels_it() {
    let mut a = audit("gone");
    let present = Present(RefCell::new(vec![1]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    run(
        &mut session,
        None,
        &present.lookup(),
        &mut a,
        &enter(key_gufi(1), 10, Efc::NotStated),
    )
    .unwrap();
    present.0.borrow_mut().clear();
    assert_eq!(session.as_ref().unwrap().len(), 1);
    let cancel = run(
        &mut session,
        None,
        &present.lookup(),
        &mut a,
        &cmd(
            20,
            HoldRequest::Cancel {
                flight: key_gufi(1),
                version: 1,
            },
        ),
    )
    .unwrap();
    assert_eq!(cancel.version, 1);
    assert!(session.as_ref().unwrap().is_empty());
}

fn full_key() -> FlightKey {
    FlightKey {
        gufi: 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
        callsign: *b"ABC101\0\0",
        dep: *b"KAAA\0\0\0\0\0\0\0\0",
        arr: *b"KBBB\0\0\0\0\0\0\0\0",
        kind: 2,
    }
}

// Derivation: tag 23, then the principal (8 bytes), the time (8), the request tag (1) and the
// key (16 + 8 + 12 + 12 + 1 = 49). A cancel then carries a version of 8, so the body is
// 8 + 8 + 1 + 49 + 8 = 74 bytes; the tag is the record kind returned beside the body.
// REQ: OA-FLT-061
#[test]
fn a_hold_command_has_its_exact_bytes_and_round_trips_in_every_form() {
    let key = full_key();
    let f = HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 270,
        turn: Turn::Left,
        leg: Leg::DistanceTenthNm(25),
        altitude_ft: Some(-5),
        efc: Efc::At(-9),
    };
    let cancel = LogInput::Hold(HoldCommand {
        principal: 7,
        time_ns: 1000,
        request: HoldRequest::Cancel {
            flight: key,
            version: 3,
        },
    });
    let (kind, body) = encode_input(&cancel).unwrap();
    assert_eq!(kind, 23);
    assert_eq!(body.len(), 74);
    assert_eq!(&body[..8], &7u64.to_le_bytes());
    assert_eq!(&body[8..16], &1000i64.to_le_bytes());
    assert_eq!(body[16], 4);
    assert_eq!(&body[17..33], &key.gufi.to_le_bytes());
    assert_eq!(&body[66..74], &3u64.to_le_bytes());
    let all = [
        cancel,
        LogInput::Hold(HoldCommand {
            principal: 1,
            time_ns: -1,
            request: HoldRequest::Enter {
                flight: key,
                fields: f,
            },
        }),
        LogInput::Hold(HoldCommand {
            principal: u64::MAX,
            time_ns: i64::MAX,
            request: HoldRequest::Amend {
                flight: key,
                version: u64::MAX,
                fields: HoldFields {
                    turn: Turn::Right,
                    leg: Leg::TimeS(u16::MAX),
                    altitude_ft: None,
                    efc: Efc::NotStated,
                    ..f
                },
            },
        }),
        LogInput::Hold(HoldCommand {
            principal: 2,
            time_ns: 2,
            request: HoldRequest::ReviseEfc {
                flight: key,
                version: 9,
                efc_ns: i64::MIN,
            },
        }),
        LogInput::Hold(HoldCommand {
            principal: 3,
            time_ns: 3,
            request: HoldRequest::WithdrawEfc {
                flight: key,
                version: 10,
            },
        }),
    ];
    let adaptation = [4u8; 32];
    let mut writer =
        crate::input_log::InputLogWriter::new(Vec::new(), adaptation, 100, 1 << 20).unwrap();
    for input in &all {
        writer.append(input).unwrap();
    }
    let bytes = writer.into_inner();
    let mut reader = crate::input_log::LogReader::new(&bytes, &adaptation).unwrap();
    for (index, input) in all.iter().enumerate() {
        let (_, decoded) = reader.next_record().unwrap().unwrap();
        assert_eq!(&decoded, input, "record {index}");
    }
    assert!(reader.next_record().unwrap().is_none());
}

// Derivation: the request tag is byte 16 of the body, and 5 is the first tag that names nothing.
// A turn tag, a leg tag and an efc tag of 2 name nothing either; an altitude not stated must carry
// zero, and an EFC not stated must carry zero; a body one byte short or one byte long is refused.
// REQ: OA-FLT-061
#[test]
fn a_malformed_hold_record_is_refused_by_name() {
    let key = full_key();
    let good = LogInput::Hold(HoldCommand {
        principal: 1,
        time_ns: 1,
        request: HoldRequest::Enter {
            flight: key,
            fields: HoldFields {
                altitude_ft: None,
                ..fields(Efc::NotStated)
            },
        },
    });
    let (_, body) = encode_input(&good).unwrap();
    let decode = |bytes: &[u8]| crate::input_log::decode_input(23, bytes);
    assert_eq!(decode(&body).unwrap(), good);
    let mut bad = body.clone();
    bad[16] = 5;
    assert!(decode(&bad).is_err());
    // After the key (17..66): fix 66, course 74, turn 76, leg tag 77, leg 78, stated 80, feet 81,
    // efc tag 85, efc 86.
    for (offset, value) in [(76, 2u8), (77, 2), (85, 2)] {
        let mut bad = body.clone();
        bad[offset] = value;
        assert!(decode(&bad).is_err(), "offset {offset}");
    }
    let mut stale_feet = body.clone();
    stale_feet[81] = 1;
    assert!(decode(&stale_feet).is_err());
    let mut stale_efc = body.clone();
    stale_efc[86] = 1;
    assert!(decode(&stale_efc).is_err());
    assert!(decode(&body[..body.len() - 1]).is_err());
    let mut long = body.clone();
    long.push(0);
    assert!(decode(&long).is_err());
}

fn two_holds(efc_a: i64, efc_b: i64) -> (Option<Box<HoldSession>>, Present, AlertControlAudit) {
    let mut a = audit("notice");
    let present = Present(RefCell::new(vec![1, 2]));
    let mut session = Some(HoldSession::new(config()).unwrap());
    run(
        &mut session,
        None,
        &present.lookup(),
        &mut a,
        &enter(key_gufi(1), 10, Efc::At(efc_a * S)),
    )
    .unwrap();
    run(
        &mut session,
        None,
        &present.lookup(),
        &mut a,
        &enter(key_gufi(2), 11, Efc::At(efc_b * S)),
    )
    .unwrap();
    (session, present, a)
}

// Derivation: the warning is 600 s. An EFC at 1,000 s is ahead until the clock is 400 s (600 s
// before it is the first moment it is due, and 399.999999999 s is 600 s and one nanosecond away),
// is due up to 999.999999999 s, and has passed at 1,000 s exactly. Due and ahead give no notice;
// the notice appears on the instant, and counts one.
// REQ: OA-DSP-125
#[test]
fn the_notice_appears_on_the_efc_instant_and_not_for_due_or_ahead_holds() {
    let (session, present, _a) = two_holds(1000, 7000);
    let live = session.as_ref().unwrap();
    let at = |ns: i64| live.cutoff_notice(ns, &present.lookup());
    assert_eq!(at(20 * S), None);
    // Both sides of the due limit: ahead by 600 s + 1 ns, then by exactly 600 s.
    let ahead = live.list(400 * S - 1, &present.lookup()).unwrap();
    assert_eq!((ahead.due, ahead.passed), (0, 0));
    let due = live.list(400 * S, &present.lookup()).unwrap();
    assert_eq!((due.due, due.passed), (1, 0));
    assert_eq!(at(400 * S), None);
    assert_eq!(at(1000 * S - 1), None);
    // Both sides of the EFC instant.
    assert_eq!(at(1000 * S), Some("EFC PASSED 1".to_owned()));
    assert_eq!(at(1000 * S + 1), Some("EFC PASSED 1".to_owned()));
    assert_eq!(at(7000 * S), Some("EFC PASSED 2".to_owned()));
}

// REQ: OA-DSP-125
#[test]
fn a_gone_flight_a_refused_list_and_an_empty_table_give_their_notices() {
    let (session, present, _a) = two_holds(5000, 6000);
    let live = session.as_ref().unwrap();
    assert_eq!(live.cutoff_notice(100 * S, &present.lookup()), None);
    present.0.borrow_mut().retain(|g| *g != 2);
    assert_eq!(
        live.cutoff_notice(100 * S, &present.lookup()),
        Some("HOLD FLIGHT GONE 1".to_owned())
    );
    present.0.borrow_mut().clear();
    assert_eq!(
        live.cutoff_notice(100 * S, &present.lookup()),
        Some("HOLD FLIGHT GONE 2".to_owned())
    );
    // A clock before the last change (at 11 s) is refused by the library, and the notice says so.
    assert_eq!(
        live.cutoff_notice(10 * S, &present.lookup()),
        Some(
            "HOLD LIST NOT SHOWN: the clock is before the last change; REPORT TO TECHNICIAN"
                .to_owned()
        )
    );
    let (both, present2, _b) = two_holds(50, 5000);
    present2.0.borrow_mut().retain(|g| *g != 2);
    assert_eq!(
        both.as_ref()
            .unwrap()
            .cutoff_notice(100 * S, &present2.lookup()),
        Some("EFC PASSED 1 HOLD FLIGHT GONE 1".to_owned())
    );
    let empty = HoldSession::new(config()).unwrap();
    assert_eq!(empty.cutoff_notice(0, &present.lookup()), None);
}

// Derivation: the largest record the family writes is a command with the longest fields: a flight
// with the longest names, an amendment with every field set, the widest time and version, and as a
// refusal the longest refusal text. A row of the outbox holds every one of them, so a command that
// is accepted today is not refused for its length once records are queued.
// REQ: OA-REG-116
#[test]
fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
    let key = FlightKey {
        gufi: u128::MAX,
        callsign: [b'Z'; 8],
        dep: [b'Z'; 12],
        arr: [b'Z'; 12],
        kind: u8::MAX,
    };
    let mut worst = fields(Efc::At(i64::MAX));
    worst.altitude_ft = Some(-99_999);
    let requests = [
        HoldRequest::Enter {
            flight: key,
            fields: worst,
        },
        HoldRequest::Amend {
            flight: key,
            version: u64::MAX,
            fields: worst,
        },
        HoldRequest::ReviseEfc {
            flight: key,
            version: u64::MAX,
            efc_ns: i64::MIN,
        },
        HoldRequest::WithdrawEfc {
            flight: key,
            version: u64::MAX,
        },
        HoldRequest::Cancel {
            flight: key,
            version: u64::MAX,
        },
    ];
    let a = audit("worst");
    for request in requests {
        let command = HoldCommand {
            principal: u64::MAX,
            time_ns: i64::MAX,
            request,
        };
        let long = "x".repeat(400);
        for reason in [None, Some(long.as_str())] {
            let event =
                crate::holds::refusal_event(&a, &command, reason.unwrap_or("")).or_else(|| {
                    // The principal is not in the registry: build the event as a registered one.
                    let mut command = command;
                    command.principal = 1;
                    crate::holds::refusal_event(&a, &command, reason.unwrap_or(""))
                });
            let event = event.expect("the refusal record builds");
            let row = crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None);
            assert!(
                row.is_ok(),
                "{} bytes against {}",
                event.details_len,
                crate::entry_pending::ROW_DETAILS_MAX
            );
        }
    }
}
