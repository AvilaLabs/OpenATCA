//! The beacon code bank in the session (OA-FLT-065): the file's refusals, record 28 byte for
//! byte, codes given through the input log and rebuilt from it, and the bank's effect on nothing
//! but codes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::code_bank_session::{parse_bank_file, MAX_BANK_BYTES};
use crate::input::parse_event_line;
use crate::input_log::{
    decode_input, encode_input, replay_log_with, Evidence, InputSide, LogInput, LoggedSession,
};
use crate::runtime::{
    regional_code_bank_sha256, regional_code_readout, regional_enable_code_bank,
    regional_new_with_profile, regional_no_code_notice, RegionalRuntime,
    DEFAULT_REGIONAL_RUN_PROFILE,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;

const S: i64 = 1_000_000_000;

fn runtime() -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    // Room for four flights: the fifth new one makes the table retire an ended flight.
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.max_flights = 4;
    regional_new_with_profile(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        profile,
    )
    .unwrap()
}

fn refusal(bytes: &[u8]) -> String {
    parse_bank_file(bytes).unwrap_err()
}

// Derivation: a bank file is at most 2048 bytes. A file of exactly 2048 bytes (a range line and
// comment padding) is taken; one byte more is refused, naming both sizes. The three lines below
// are blank, a comment and a range, so the bad line is line 3 in each refusal.
// REQ: OA-FLT-065
#[test]
fn a_bank_file_is_refused_with_its_reason_and_its_line() {
    let mut full = b"RANGE 4001 4077\n".to_vec();
    full.resize(MAX_BANK_BYTES, b'#');
    assert!(parse_bank_file(&full).is_ok());
    full.push(b'#');
    assert_eq!(
        refusal(&full),
        "code bank is 2049 bytes, over the 2048 allowed"
    );
    assert_eq!(refusal(&[0xFF, 0xFE]), "code bank line 1 is not UTF-8");
    assert_eq!(
        refusal(b"# a\nRANGE 4001 4002\nRANGE \xC0\xAF\n\xFF\n"),
        "code bank line 3 is not UTF-8"
    );
    let line3 = |tail: &str| refusal(format!("\n# note\n{tail}\n").as_bytes());
    assert_eq!(
        line3("RANGE 4001"),
        "code bank line 3 is not blank, a # comment or RANGE <lo> <hi>"
    );
    assert_eq!(
        line3("RANGE 4001 4008"),
        "code bank line 3 has a code that is not four octal digits"
    );
    assert_eq!(
        line3("RANGE 4077 4001"),
        "code bank line 3 has a low code above its high code"
    );
    let many: String = (0..65).map(|_| "RANGE 4001 4001\n").collect();
    assert_eq!(
        refusal(many.as_bytes()),
        "code bank has more than 64 ranges"
    );
    let sixty_four: String = (0..64).map(|_| "RANGE 4001 4001\n").collect();
    assert!(parse_bank_file(sixty_four.as_bytes()).is_ok());
    // Empty, comment-only and all-reserved banks have nothing to issue.
    let empty = "code bank has no code that can be issued";
    assert_eq!(refusal(b""), empty);
    assert_eq!(refusal(b"# nothing\n"), empty);
    assert_eq!(refusal(b"RANGE 1200 1277\n"), empty);
}

// Derivation: record 28 is the file's 32 digest bytes after the 28 tag, nothing else. 31 bytes
// are truncated, 33 have a trailing byte; both are refused, not read.
// REQ: OA-FLT-065, OA-REG-078
#[test]
fn record_28_is_the_digest_and_nothing_else() {
    let input = LogInput::CodeBank { sha256: [7; 32] };
    assert_eq!(encode_input(&input).unwrap(), (28, vec![7; 32]));
    assert_eq!(decode_input(28, &[7; 32]).unwrap(), input);
    assert!(decode_input(28, &[7; 31]).is_err());
    assert!(decode_input(28, &[7; 33]).is_err());
    assert!(decode_input(29, &[7; 32]).is_err());
}

fn flight_row(gufi: u128, seq: u64, t: i64, body: &str) -> crate::NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{seq}\tFLIGHT\t{gufi:032X}\t{:06X}\tZAU1\t{body}",
        0xabc100 + gufi
    ))
    .unwrap()
}

fn position(seq: u64, t: i64) -> crate::NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{seq}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB",
        0, 0xabc101
    ))
    .unwrap()
}

/// One cutoff at `second`: the flights in `go` become live, those in `end` complete.
fn step(second: i64, go: &[u128], end: &[u128]) -> LogInput {
    let t = second * S;
    let mut seq = u64::try_from(second).unwrap() * 100;
    let mut events = vec![position(seq, t)];
    for gufi in go {
        seq += 1;
        events.push(flight_row(
            *gufi,
            seq,
            t,
            &format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t2"),
        ));
    }
    for gufi in end {
        seq += 1;
        events.push(flight_row(*gufi, seq, t, "FLIGHT\tCOMPLETE"));
    }
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
        },
        stamp: crate::entry_audit::Stamp {
            wall_ms: 1_700_000_000_000 + second * 1000,
            monotonic_ns: u64::try_from(t).unwrap(),
        },
    }
}

fn code_of(runtime: &RegionalRuntime, gufi: u128) -> String {
    regional_code_readout(runtime, &oa_flight::key_gufi(gufi)).unwrap()
}

/// Three codes (4001, 4002, 4003): flights 1 and 2 go live, 1 ends, 3 goes live, 4 goes live with
/// no code free, and 5 is new when the table is full of four.
fn session_inputs(bank_sha: Option<[u8; 32]>) -> Vec<LogInput> {
    let mut inputs: Vec<LogInput> = bank_sha
        .into_iter()
        .map(|sha256| LogInput::CodeBank { sha256 })
        .collect();
    inputs.extend([
        step(1, &[1, 2], &[]),
        step(2, &[], &[1]),
        step(3, &[3], &[]),
        step(4, &[4], &[]),
        step(5, &[5], &[]),
    ]);
    inputs
}

const BANK: &[u8] = b"RANGE 4001 4003\n";

// Derivation: the bank issues the first free code after the last one issued, so flights 1 and 2
// get 4001 and 4002. Flight 1 ends and its 4001 is back at once. Flight 3 gets 4003 (the first
// free after 4002) and flight 4 gets 4001: the returned code is the last to be reused. Flight 5
// finds all three held: refused and counted once, and shown as the one flight with no code.
// Replayed from the log alone, every flight has the same code.
// REQ: OA-FLT-065
#[test]
fn codes_given_in_a_run_are_the_codes_of_its_replay() {
    let config = parse_bank_file(BANK).unwrap();
    let mut live_runtime = runtime();
    regional_enable_code_bank(&mut live_runtime, &config).unwrap();
    let mut live = LoggedSession::new(live_runtime, Vec::new(), 1_000, 1 << 24).unwrap();
    let dir = std::env::temp_dir().join(format!("oa-code-bank-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    *live.side_mut() = InputSide::in_dir(&dir);
    let mut evidence = Vec::new();
    let mut seen = Vec::new();
    for input in &session_inputs(Some(config.sha256())) {
        evidence.push(live.apply(input).unwrap().evidence);
        seen.push(
            (1..=5)
                .map(|g| code_of(&live.runtime, g))
                .collect::<Vec<_>>(),
        );
    }
    assert!(matches!(&evidence[0], Evidence::Done(text)
        if *text == format!("code bank {}", oa_sha256::to_hex(&config.sha256()))));
    let no_free = "NO CODE: EVERY ISSUABLE CODE IS HELD";
    let not_yet = "NO CODE: NOT GIVEN YET";
    // After each record: the codes of flights 1 to 5 (record 0 is the bank's digest).
    assert_eq!(seen[0], [not_yet; 5]);
    assert_eq!(
        seen[1],
        ["CODE 4001", "CODE 4002", not_yet, not_yet, not_yet]
    );
    // Flight 1 ended: its code is back, and one of three is held.
    assert_eq!(seen[2], [not_yet, "CODE 4002", not_yet, not_yet, not_yet]);
    assert_eq!(
        seen[3],
        [not_yet, "CODE 4002", "CODE 4003", not_yet, not_yet]
    );
    // The returned 4001 was the last to be reused; with all three held a flight with none is told so.
    assert_eq!(
        seen[4],
        [no_free, "CODE 4002", "CODE 4003", "CODE 4001", no_free]
    );
    let last = seen.last().unwrap();
    assert_eq!(last, &seen[4]);
    assert_eq!(seen.len(), 6);
    assert_eq!(
        regional_no_code_notice(&live.runtime).as_deref(),
        Some("NO CODE 1 FLIGHT")
    );
    let bytes = live.into_log().into_inner();
    // The replay gives the same codes and the same evidence.
    let mut fresh = runtime();
    regional_enable_code_bank(&mut fresh, &config).unwrap();
    let mut side = InputSide::in_dir(&dir);
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    for gufi in 1..=5 {
        assert_eq!(
            code_of(&fresh, gufi),
            last[usize::try_from(gufi - 1).unwrap()]
        );
    }
    // Without the file the replay is refused at record 28 by name; another file is refused naming
    // both digests.
    let mut bare = runtime();
    let none = replay_log_with(&mut bare, &mut side, &bytes).unwrap();
    assert!(
        matches!(&none[0], Evidence::Refused(text) if text.contains("was given none")
        && text.contains(&oa_sha256::to_hex(&config.sha256())))
    );
    let other = parse_bank_file(b"RANGE 4001 4004\n").unwrap();
    let mut wrong = runtime();
    regional_enable_code_bank(&mut wrong, &other).unwrap();
    let differ = replay_log_with(&mut wrong, &mut side, &bytes).unwrap();
    assert!(matches!(&differ[0], Evidence::Refused(text)
        if text.contains(&oa_sha256::to_hex(&config.sha256()))
            && text.contains(&oa_sha256::to_hex(&other.sha256()))));
    let _ = std::fs::remove_dir_all(&dir);
}

// The bank assigns only: with it on and off the same cutoffs give the same tracks,
// open and closed alerts, correlation and flight views, and without a bank nothing is shown.
// REQ: OA-FLT-065, OA-TRK-323
#[test]
fn the_bank_changes_no_track_alert_or_correlation() {
    let config = parse_bank_file(BANK).unwrap();
    let mut on = runtime();
    regional_enable_code_bank(&mut on, &config).unwrap();
    let mut off = runtime();
    assert_eq!(regional_code_bank_sha256(&off), None);
    assert_eq!(regional_no_code_notice(&off), None);
    assert_eq!(regional_code_readout(&off, &oa_flight::key_gufi(1)), None);
    let mut dirs = (InputSide::none(), InputSide::none());
    for input in session_inputs(None) {
        let a = crate::input_log::apply_with(&mut on, &mut dirs.0, &input);
        let b = crate::input_log::apply_with(&mut off, &mut dirs.1, &input);
        let (fa, fb) = (a.frame.unwrap(), b.frame.unwrap());
        // The picture differs only by the strip's notice, which is there only while a flight
        // holds no code; before that the frame is the same, bit for bit.
        let noticed = regional_no_code_notice(&on).is_some();
        assert_eq!(
            fa.surveillance.frame_sha256 == fb.surveillance.frame_sha256,
            !noticed
        );
        assert_eq!(
            format!("{:?}", (&fa.surveillance.tracks, &fa.surveillance.ca_open)),
            format!("{:?}", (&fb.surveillance.tracks, &fb.surveillance.ca_open))
        );
        assert_eq!(
            format!("{:?}", (&fa.surveillance.ca_closed, &fa.flight_correlation)),
            format!("{:?}", (&fb.surveillance.ca_closed, &fb.flight_correlation))
        );
        assert_eq!(fa.flights.len(), fb.flights.len());
        assert_eq!(fa.flight_data.len(), fb.flight_data.len());
    }
}

// Derivation: three codes and thirty flights, ten times as many. Each cutoff makes one flight live
// and completes the one two before it, so two are live at once, fewer than the codes. Every flight
// has a code the cutoff it goes live, none is refused, and no notice is ever shown, though the
// table holds four and retires ended flights as it fills.
// REQ: OA-FLT-065
#[test]
fn ten_times_as_many_flights_as_codes_pass_through_a_session_and_none_is_refused() {
    let config = parse_bank_file(b"RANGE 4001 4003\n").unwrap();
    let mut rt = runtime();
    regional_enable_code_bank(&mut rt, &config).unwrap();
    let mut side = InputSide::none();
    for second in 1..=30_i64 {
        let gufi = u128::try_from(second).unwrap();
        let end: Vec<u128> = if gufi > 2 { vec![gufi - 2] } else { vec![] };
        let input = step(second, &[gufi], &end);
        let applied = crate::input_log::apply_with(&mut rt, &mut side, &input);
        assert!(
            applied.frame.is_some(),
            "cutoff {second}: {:?}",
            applied.evidence
        );
        assert!(code_of(&rt, gufi).starts_with("CODE "), "flight {gufi}");
        assert_eq!(regional_no_code_notice(&rt), None, "cutoff {second}");
    }
}

// Derivation: the notice is " | NO CODE 3 FLIGHTS" after the text, 20 characters with its " | ",
// so at width 40 the text keeps 20. Exactly 20 characters fit whole; 21 lose their last; a long
// text keeps only the first 20; a notice already in the text is taken out, not repeated; and
// without a notice the text is cut to the width only.
// REQ: OA-FLT-065
#[test]
fn the_notice_ends_the_row_once_and_the_text_is_cut_before_it() {
    use crate::code_bank_session::{no_code_notice, with_notice};
    let notice = no_code_notice(3).unwrap();
    assert_eq!(notice, "NO CODE 3 FLIGHTS");
    assert_eq!(no_code_notice(0), None);
    let n = Some(notice.as_str());
    let twenty = "ABCDEFGHIJKLMNOPQRST";
    assert_eq!(
        with_notice(twenty, n, 40),
        format!("{twenty} | NO CODE 3 FLIGHTS")
    );
    assert_eq!(with_notice(twenty, n, 40).len(), 40);
    assert_eq!(
        with_notice("ABCDEFGHIJKLMNOPQRSTU", n, 40),
        format!("{twenty} | NO CODE 3 FLIGHTS")
    );
    assert_eq!(with_notice(&"x".repeat(500), n, 128).len(), 128);
    assert_eq!(
        with_notice("SELECT 1 | NO CODE 2 FLIGHTS", n, 128),
        "SELECT 1 | NO CODE 3 FLIGHTS"
    );
    assert_eq!(with_notice("ABC", n, 4), " | NO CODE 3 FLIGHTS");
    // One flight reads in the singular, and both forms are taken out of a text before the new one.
    assert_eq!(no_code_notice(1).as_deref(), Some("NO CODE 1 FLIGHT"));
    assert_eq!(no_code_notice(2).as_deref(), Some("NO CODE 2 FLIGHTS"));
    assert_eq!(
        with_notice("SELECT 1 | NO CODE 1 FLIGHT", n, 128),
        "SELECT 1 | NO CODE 3 FLIGHTS"
    );
    // An operator text that only contains the lead is whole: no digits, no flights word, or more text after.
    for kept in [
        "SELECT x | NO CODE: EVERY ISSUABLE CODE IS HELD",
        "NOTE | NO CODE 12",
        "NOTE | NO CODE 5 FLIGHTSX",
        "NOTE | NO CODE FLIGHT",
        "NOTE | NO CODE 5 FLIGHT TWO",
    ] {
        assert_eq!(
            with_notice(kept, n, 128),
            format!("{kept} | NO CODE 3 FLIGHTS"),
            "{kept}"
        );
    }
    assert_eq!(with_notice(&"y".repeat(200), None, 128), "y".repeat(128));
    assert_eq!(with_notice("short", None, 128), "short");
}

// Derivation: two codes (4001, 4002). Flights 1 and 2 hold them; flights 3 and 4 are refused in that
// order and wait. Flight 1 ends: its 4001 goes to flight 3, the first refused, in that same cutoff.
// Flight 2 ends: 4002 goes to flight 4. The replay from the log gives the same codes and evidence.
// REQ: OA-FLT-065
#[test]
fn waiting_flights_are_given_freed_codes_in_refusal_order_and_a_replay_agrees() {
    let config = parse_bank_file(b"RANGE 4001 4002\n").unwrap();
    let inputs = vec![
        LogInput::CodeBank {
            sha256: config.sha256(),
        },
        step(1, &[1, 2], &[]),
        step(2, &[3, 4], &[]),
        step(3, &[], &[1]),
        step(4, &[], &[2]),
    ];
    let mut rt = runtime();
    regional_enable_code_bank(&mut rt, &config).unwrap();
    let mut live = LoggedSession::new(rt, Vec::new(), 1_000, 1 << 24).unwrap();
    let dir = std::env::temp_dir().join(format!("oa-code-bank-wait-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    *live.side_mut() = InputSide::in_dir(&dir);
    let mut evidence = Vec::new();
    let mut seen = Vec::new();
    for input in &inputs {
        evidence.push(live.apply(input).unwrap().evidence);
        seen.push(
            (1..=4)
                .map(|g| code_of(&live.runtime, g))
                .collect::<Vec<_>>(),
        );
    }
    let full = "NO CODE: EVERY ISSUABLE CODE IS HELD";
    assert_eq!(seen[2], ["CODE 4001", "CODE 4002", full, full]);
    assert_eq!(regional_no_code_notice(&live.runtime), None);
    assert_eq!(seen[3][2], "CODE 4001");
    assert_eq!(seen[4][3], "CODE 4002");
    // After step 2 two flights waited; the notice read two flights in the plural.
    let bytes = live.into_log().into_inner();
    let mut fresh = runtime();
    regional_enable_code_bank(&mut fresh, &config).unwrap();
    let mut side = InputSide::in_dir(&dir);
    assert_eq!(
        replay_log_with(&mut fresh, &mut side, &bytes).unwrap(),
        evidence
    );
    for gufi in 1..=4_u128 {
        assert_eq!(
            code_of(&fresh, gufi),
            seen[4][usize::try_from(gufi - 1).unwrap()]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
