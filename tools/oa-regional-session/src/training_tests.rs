//! Tests of the training mode: the mode and its one choice, the check that keeps training and live
//! traffic apart (each refusal, its reason, its count), the scenario, the simulator and the
//! answers of the pilot and the neighbouring position with their delays.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_pilot_sim::{RESPONSE_DELAY_MS, STEP_MS};

const HEADER: &str = "OA-TRAINING\t1\n";

fn line(
    callsign: &str,
    address: &str,
    altitude: i32,
    speed: u16,
    heading: u16,
    unit: u8,
) -> String {
    format!("AIRCRAFT\t{callsign}\t{address}\t410000000\t-870000000\t{altitude}\t{speed}\t{heading}\t{unit}\n")
}

fn scenario() -> Scenario {
    let text = format!(
        "{HEADER}# two aircraft\n\n{}{}",
        line("TRN101", "ABC101", 20_000, 250, 90, 1),
        line("TRN102", "ABC102", 12_000, 300, 270, 2)
    );
    parse_scenario(text.as_bytes()).unwrap()
}

fn one(extra: &str) -> Result<Scenario, String> {
    parse_scenario(format!("{HEADER}{extra}").as_bytes())
}

fn view(address: u32) -> TargetView {
    TargetView {
        address,
        generation: 1,
        identity_claims: 1,
        identity_present: 1,
        reserved: 0,
        identity: oa_display::interaction::FlightIdentity {
            gufi: [1; 16],
            aircraft_address: address,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
        },
    }
}

fn training() -> LinkGuard {
    LinkGuard::new(SessionMode::Training)
}

fn live() -> LinkGuard {
    LinkGuard::new(SessionMode::Live)
}

const LIVE_IN: Link<'static> = Link::Input {
    source: InputSource::Live,
    name: "--input feed.tsv",
};
const SIM_IN: Link<'static> = Link::Input {
    source: InputSource::Simulated,
    name: "--training scenario.tsv",
};
const LIVE_OUT: Link<'static> = Link::Output {
    to: OutputTo::Live,
    name: "bundle export",
};
const OWN_OUT: Link<'static> = Link::Output {
    to: OutputTo::Own,
    name: "--out DIR",
};
const NODE: Link<'static> = Link::Node {
    name: "spare following the log",
};

// REQ: OA-TRN-001
#[test]
fn a_session_is_live_until_a_mode_is_chosen_and_the_mode_is_chosen_once() {
    let mut state = SessionState::default();
    assert_eq!(state.mode(), SessionMode::Live);
    assert!(!state.mode().is_training());
    assert!(state.choose(SessionMode::Training).is_ok());
    assert_eq!(state.mode(), SessionMode::Training);
    // A second choice, to the same mode or to the other, is refused and changes nothing.
    let refused = state.choose(SessionMode::Live).unwrap_err();
    assert!(refused.contains("cannot change while running"), "{refused}");
    assert!(state.choose(SessionMode::Training).is_err());
    assert_eq!(state.mode(), SessionMode::Training);
}

// REQ: OA-TRN-001
#[test]
fn a_mode_is_not_chosen_once_the_first_cutoff_was_taken() {
    let mut state = SessionState::default();
    state.start_running();
    assert!(state.choose(SessionMode::Training).is_err());
    assert_eq!(state.mode(), SessionMode::Live);
    // A session that began in training stays so past its first cutoff.
    let mut state = SessionState::default();
    state.choose(SessionMode::Training).unwrap();
    state.start_running();
    assert!(state.choose(SessionMode::Live).is_err());
    assert_eq!(state.mode(), SessionMode::Training);
}

// REQ: OA-TRN-001
#[test]
fn the_words_of_the_two_modes_are_the_ones_the_manifest_states() {
    assert_eq!(SessionMode::Live.word(), "RECORDED_REPLAY");
    assert_eq!(SessionMode::Training.word(), "TRAINING");
    assert_eq!(TRAINING_TEXT, "TRAINING");
}

// REQ: OA-TRN-005
#[test]
fn training_refuses_a_live_input_with_its_reason_and_counts_it() {
    let mut guard = training();
    let refused = guard.admit(&LIVE_IN).unwrap_err();
    assert_eq!(refused.kind, RefusalKind::LiveInput);
    assert_eq!(
        refused.text,
        "TRAINING REFUSES LIVE INPUT: --input feed.tsv"
    );
    assert_eq!(guard.counts(), [1, 0, 0, 0, 0]);
    assert!(guard.admit(&LIVE_IN).is_err());
    assert_eq!(guard.counts(), [2, 0, 0, 0, 0]);
    // The simulator's own input is taken and not counted.
    assert!(guard.admit(&SIM_IN).is_ok());
    assert_eq!(guard.total(), 2);
}

// REQ: OA-TRN-006
#[test]
fn training_refuses_an_output_to_a_live_consumer_and_takes_its_own() {
    let mut guard = training();
    let refused = guard.admit(&LIVE_OUT).unwrap_err();
    assert_eq!(refused.kind, RefusalKind::LiveOutput);
    assert_eq!(
        refused.text,
        "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: bundle export"
    );
    assert_eq!(guard.counts(), [0, 1, 0, 0, 0]);
    assert!(guard.admit(&OWN_OUT).is_ok());
    assert_eq!(guard.total(), 1);
    // A live session sends its output to a live consumer.
    assert!(live().admit(&LIVE_OUT).is_ok());
}

// REQ: OA-TRN-007
#[test]
fn training_refuses_a_live_node_network_link_and_a_live_session_takes_it() {
    let mut guard = training();
    let refused = guard.admit(&NODE).unwrap_err();
    assert_eq!(refused.kind, RefusalKind::LiveNode);
    assert_eq!(
        refused.text,
        "TRAINING REFUSES A LIVE NODE LINK: spare following the log"
    );
    assert_eq!(guard.counts(), [0, 0, 1, 0, 0]);
    assert!(live().admit(&NODE).is_ok());
}

// REQ: OA-TRN-008
#[test]
fn a_live_session_refuses_a_simulated_input_with_its_reason_and_counts_it() {
    let mut guard = live();
    let refused = guard.admit(&SIM_IN).unwrap_err();
    assert_eq!(refused.kind, RefusalKind::SimulatedInput);
    assert_eq!(
        refused.text,
        "A LIVE SESSION REFUSES SIMULATED INPUT: --training scenario.tsv"
    );
    assert_eq!(guard.counts(), [0, 0, 0, 1, 0]);
    // A live input is what a live session takes.
    assert!(guard.admit(&LIVE_IN).is_ok());
    assert!(guard.admit(&OWN_OUT).is_ok());
    assert_eq!(guard.total(), 1);
}

// REQ: OA-TRN-008
#[test]
fn a_recording_with_a_simulated_line_anywhere_says_so() {
    assert!(recording_is_simulated(b"OA-RS\t1\nSIMULATED\t1\nv1\t1\n"));
    // Other line ends, a blank line before it, or rows appended to a live recording.
    assert!(recording_is_simulated(
        b"OA-RS\t1\r\nSIMULATED\t1\r\nv1\t1\r\n"
    ));
    assert!(recording_is_simulated(b"OA-RS\t1\n\nSIMULATED\t1\n"));
    assert!(recording_is_simulated(
        b"OA-RS\t1\nv1\t1\nOA-RS\t1\nSIMULATED\t1\n"
    ));
    assert!(recording_is_simulated(b"OA-RS\t1\nSIMULATED\t2\n"));
    assert!(!recording_is_simulated(b"OA-RS\t1\nv1\t1\n"));
    assert!(!recording_is_simulated(b"OA-RS\t1\nv1\tSIMULATED\n"));
    assert!(!recording_is_simulated(b"OA-RS\t1\n"));
    assert!(!recording_is_simulated(b""));
}

// REQ: OA-TRN-009
#[test]
fn every_refusal_of_a_list_of_links_is_told_and_counted_by_its_kind() {
    let mut guard = training();
    let refused = guard
        .admit_all(&[LIVE_IN, SIM_IN, LIVE_OUT, OWN_OUT, NODE, LIVE_IN])
        .unwrap_err();
    let kinds: Vec<RefusalKind> = refused.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        [
            RefusalKind::LiveInput,
            RefusalKind::LiveOutput,
            RefusalKind::LiveNode,
            RefusalKind::LiveInput
        ]
    );
    assert_eq!(guard.counts(), [2, 1, 1, 0, 0]);
    assert_eq!(guard.total(), 4);
    let text = refusals_text(&refused);
    assert!(text.contains("TRAINING REFUSES LIVE INPUT: --input feed.tsv; TRAINING REFUSES OUTPUT"));
    assert!(
        text.ends_with("; 4 REFUSED; correct the options and start again"),
        "{text}"
    );
    // Links that are all taken are not an error and count nothing.
    let mut clean = training();
    assert!(clean.admit_all(&[SIM_IN, OWN_OUT]).is_ok());
    assert!(clean.admit_all(&[]).is_ok());
    assert_eq!(clean.total(), 0);
}

// REQ: OA-TRN-009, OA-TRN-016
#[test]
fn a_word_of_the_pilot_is_refused_by_a_live_session_by_name_and_counted() {
    let mut guard = live();
    let refused = guard.admit_entry("HEADING").unwrap_err();
    assert_eq!(refused.kind, RefusalKind::TrainingEntry);
    assert_eq!(refused.text, "TRAINING ENTRY IN A LIVE SESSION: HEADING");
    assert_eq!(guard.counts(), [0, 0, 0, 0, 1]);
    assert!(guard.admit_entry("SPEED").is_err());
    assert_eq!(guard.counts(), [0, 0, 0, 0, 2]);
    let mut guard = training();
    assert!(guard.admit_entry("HEADING").is_ok());
    assert_eq!(guard.total(), 0);
}

// REQ: OA-TRN-009
#[test]
fn the_name_in_a_refusal_is_printable_ascii_cut_at_sixty() {
    let exactly = "a".repeat(60);
    let over = "a".repeat(61);
    let mut guard = training();
    let kept = guard
        .admit(&Link::Input {
            source: InputSource::Live,
            name: &exactly,
        })
        .unwrap_err();
    assert_eq!(kept.text, format!("{REFUSE_LIVE_INPUT}{exactly}"));
    let cut = guard
        .admit(&Link::Input {
            source: InputSource::Live,
            name: &over,
        })
        .unwrap_err();
    assert_eq!(cut.text, format!("{REFUSE_LIVE_INPUT}{exactly}"));
    let odd = guard
        .admit(&Link::Input {
            source: InputSource::Live,
            name: "a\tb\u{e9}\nc",
        })
        .unwrap_err();
    assert_eq!(odd.text, format!("{REFUSE_LIVE_INPUT}a?b??c"));
}

// REQ: OA-TRN-009
#[test]
fn the_counts_do_not_wrap() {
    let mut guard = training();
    guard.counts[0] = u64::MAX;
    assert!(guard.admit(&LIVE_IN).is_err());
    assert_eq!(guard.counts()[0], u64::MAX);
    assert_eq!(guard.total(), u64::MAX);
}

// REQ: OA-TRN-010
#[test]
fn the_head_of_a_training_log_is_told_from_the_head_of_a_live_one() {
    let mut head = vec![0u8; 49];
    head[..8].copy_from_slice(b"OAINLOG2");
    head[48] = TRAINING_RECORD_KIND;
    assert!(log_head_is_training(&head));
    head[48] = TRAINING_RECORD_KIND - 1;
    assert!(!log_head_is_training(&head));
    head[48] = TRAINING_RECORD_KIND;
    head[0] = b'X';
    assert!(!log_head_is_training(&head));
    // A head too short to hold the kind byte says nothing.
    assert!(!log_head_is_training(&head[..48]));
    assert!(!log_head_is_training(&[]));
}

// REQ: OA-TRN-017
#[test]
fn a_scenario_is_a_header_and_its_aircraft_with_comments_and_blank_lines_skipped() {
    let scenario = scenario();
    assert_eq!(scenario.aircraft.len(), 2);
    let first = &scenario.aircraft[0];
    assert_eq!(first.callsign, "TRN101");
    assert_eq!(first.address, 0xABC101);
    assert_eq!(
        (first.lat_e7, first.lon_e7, first.altitude_ft),
        (410_000_000, -870_000_000, 20_000)
    );
    assert_eq!(
        (first.speed_kt, first.heading_deg, first.owner_unit),
        (250, 90, 1)
    );
    assert_eq!(scenario.aircraft[1].owner_unit, 2);
}

// REQ: OA-TRN-017
#[test]
fn a_scenario_has_at_most_thirty_two_aircraft() {
    let build = |n: usize| {
        let mut text = String::from(HEADER);
        for i in 0..n {
            text.push_str(&line(
                &format!("T{i:03}"),
                &format!("{:X}", i + 1),
                10_000,
                250,
                90,
                1,
            ));
        }
        parse_scenario(text.as_bytes())
    };
    assert_eq!(build(32).unwrap().aircraft.len(), 32);
    let refused = build(33).unwrap_err();
    assert!(
        refused.contains("scenario line 34: a scenario has at most 32 aircraft"),
        "{refused}"
    );
    assert_eq!(MAX_AIRCRAFT, 32);
}

// REQ: OA-TRN-017
#[test]
fn a_scenario_file_is_at_most_sixteen_kib() {
    let filler = |bytes: usize| {
        let mut text = String::from(HEADER);
        text.push_str(&line("TRN101", "ABC101", 20_000, 250, 90, 1));
        text.push('#');
        let pad = bytes - text.len();
        text.push_str(&"x".repeat(pad));
        text
    };
    assert!(parse_scenario(filler(16 * 1024).as_bytes()).is_ok());
    let refused = parse_scenario(filler(16 * 1024 + 1).as_bytes()).unwrap_err();
    assert!(refused.contains("exceeds 16 KiB"), "{refused}");
}

// REQ: OA-TRN-017
#[test]
fn a_scenario_needs_its_header_an_aircraft_and_utf8() {
    assert!(parse_scenario(b"")
        .unwrap_err()
        .contains("OA-TRAINING header"));
    assert!(parse_scenario(b"OA-TRAINING\t2\n")
        .unwrap_err()
        .contains("OA-TRAINING header"));
    assert!(parse_scenario(b"OA-RS\t1\n")
        .unwrap_err()
        .contains("OA-TRAINING header"));
    assert!(parse_scenario(b"OA-TRAINING\t1\n")
        .unwrap_err()
        .contains("no aircraft"));
    assert!(parse_scenario(b"OA-TRAINING\t1\n\n# only a comment\n")
        .unwrap_err()
        .contains("no aircraft"));
    assert!(parse_scenario(b"OA-TRAINING\t1\n\xff\xfe")
        .unwrap_err()
        .contains("not UTF-8"));
    let other = one("WIND\t1\n").unwrap_err();
    assert!(
        other.contains("scenario line 2: only AIRCRAFT lines are known"),
        "{other}"
    );
}

// REQ: OA-TRN-017
#[test]
fn each_field_of_an_aircraft_is_held_to_its_bounds_exactly() {
    let ok = |c: &str, a: &str, alt: i32, s: u16, h: u16, u: u8| one(&line(c, a, alt, s, h, u));
    // Callsign: 1 to 8 letters or digits.
    assert!(ok("A", "1", 100, 100, 0, 1).is_ok());
    assert!(ok("ABCD1234", "1", 100, 100, 0, 1).is_ok());
    assert!(ok("ABCD12345", "1", 100, 100, 0, 1)
        .unwrap_err()
        .contains("callsign"));
    assert!(ok("", "1", 100, 100, 0, 1)
        .unwrap_err()
        .contains("callsign"));
    assert!(ok("AB-1", "1", 100, 100, 0, 1)
        .unwrap_err()
        .contains("callsign"));
    // Address: 1 to FFFFFF.
    assert!(ok("A", "FFFFFF", 100, 100, 0, 1).is_ok());
    assert!(ok("A", "1000000", 100, 100, 0, 1)
        .unwrap_err()
        .contains("address"));
    assert!(ok("A", "0", 100, 100, 0, 1)
        .unwrap_err()
        .contains("address"));
    assert!(ok("A", "XYZ", 100, 100, 0, 1)
        .unwrap_err()
        .contains("address"));
    // Altitude: the sector, 0 to 45,000 ft.
    assert!(ok("A", "1", 0, 100, 0, 1).is_ok());
    assert!(ok("A", "1", 45_000, 100, 0, 1).is_ok());
    assert!(ok("A", "1", 45_001, 100, 0, 1)
        .unwrap_err()
        .contains("altitude"));
    assert!(ok("A", "1", -1, 100, 0, 1)
        .unwrap_err()
        .contains("altitude"));
    // Speed: 100 to 500 knots.
    assert!(ok("A", "1", 100, 500, 0, 1).is_ok());
    assert!(ok("A", "1", 100, 501, 0, 1).unwrap_err().contains("speed"));
    assert!(ok("A", "1", 100, 99, 0, 1).unwrap_err().contains("speed"));
    // Heading: 0 to 359.
    assert!(ok("A", "1", 100, 100, 359, 1).is_ok());
    assert!(ok("A", "1", 100, 100, 360, 1)
        .unwrap_err()
        .contains("heading"));
    // Position: 1 or 2.
    assert!(ok("A", "1", 100, 100, 0, 2).is_ok());
    assert!(ok("A", "1", 100, 100, 0, 0)
        .unwrap_err()
        .contains("position is 1 or 2"));
    assert!(ok("A", "1", 100, 100, 0, 3)
        .unwrap_err()
        .contains("position is 1 or 2"));
}

// REQ: OA-TRN-017
#[test]
fn a_position_off_the_globe_a_wrong_field_count_and_a_repeated_address_are_refused_by_line() {
    let at = |lat: i64, lon: i64| one(&format!("AIRCRAFT\tA\t1\t{lat}\t{lon}\t100\t100\t0\t1\n"));
    assert!(at(900_000_000, 1_800_000_000).is_ok());
    assert!(at(-900_000_000, -1_800_000_000).is_ok());
    assert!(at(900_000_001, 0)
        .unwrap_err()
        .contains("outside the globe"));
    assert!(at(0, 1_800_000_001)
        .unwrap_err()
        .contains("outside the globe"));
    assert!(at(0, -1_800_000_001)
        .unwrap_err()
        .contains("outside the globe"));
    let short = one("AIRCRAFT\tA\t1\n").unwrap_err();
    assert!(
        short.contains("scenario line 2: an AIRCRAFT line has nine fields"),
        "{short}"
    );
    let word = one("AIRCRAFT\tA\t1\tx\t0\t100\t100\t0\t1\n").unwrap_err();
    assert!(word.contains("latitude is not a whole number"), "{word}");
    let twice = format!(
        "{}{}",
        line("A", "1", 100, 100, 0, 1),
        line("B", "1", 100, 100, 0, 1)
    );
    let refused = one(&twice).unwrap_err();
    assert!(
        refused.contains("scenario line 3: address is already in the scenario"),
        "{refused}"
    );
    assert!(refused.ends_with("correct the scenario and start again"));
}

// REQ: OA-TRN-003
#[test]
fn the_first_cutoff_is_at_one_second_gives_the_flights_their_rows_and_each_later_one_a_second_more()
{
    let mut trainer = Trainer::new(&scenario());
    assert_eq!((trainer.now_ms(), trainer.built()), (0, 0));
    let first = trainer.next_batch().unwrap();
    assert_eq!(first.receipt_ns, START_MS * 1_000_000);
    // Two position reports and five flight rows for each aircraft.
    assert_eq!(first.events.len(), 2 + 2 * 5);
    assert_eq!((trainer.now_ms(), trainer.built()), (START_MS, 1));
    let second = trainer.next_batch().unwrap();
    assert_eq!(second.receipt_ns, (START_MS + STEP_MS) * 1_000_000);
    // A later cutoff carries only the position reports.
    assert_eq!(second.events.len(), 2);
    let third = trainer.next_batch().unwrap();
    assert_eq!(third.receipt_ns, (START_MS + 2 * STEP_MS) * 1_000_000);
    assert_eq!(trainer.built(), 3);
}

// REQ: OA-TRN-003
#[test]
fn the_traffic_is_a_function_of_the_scenario_and_the_entries_given() {
    let make = |entry: bool| {
        let mut trainer = Trainer::new(&scenario());
        let mut said = Vec::new();
        for step in 0..12 {
            trainer.next_batch().unwrap();
            if entry && step == 1 {
                trainer
                    .pilot_entry(0xABC101, PilotEntry::Heading(180))
                    .unwrap();
            }
            said.extend(trainer.take_said());
        }
        (trainer.recording_text().to_owned(), said)
    };
    assert_eq!(make(true), make(true));
    // An entry changes what the aircraft do, and nothing else does.
    assert_ne!(make(true).0, make(false).0);
    assert!(make(false).1.is_empty());
}

// REQ: OA-TRN-010
#[test]
fn the_traffic_kept_is_a_recording_that_says_it_is_simulated_and_has_every_cutoff() {
    let mut trainer = Trainer::new(&scenario());
    assert!(trainer
        .recording_text()
        .starts_with("OA-RS\t1\nSIMULATED\t1\n"));
    assert!(recording_is_simulated(trainer.recording_text().as_bytes()));
    let before = trainer.recording_text().len();
    trainer.next_batch().unwrap();
    trainer.next_batch().unwrap();
    let text = trainer.recording_text();
    assert!(text.len() > before);
    // Each cutoff's receipt time is there, and the header is kept once.
    assert!(text.contains("\tv1\t") || text.contains("v1\t1000000000\t"));
    assert!(text.contains("v1\t2000000000\t"));
    assert_eq!(text.matches("OA-RS\t1\n").count(), 1);
}

// REQ: OA-TRN-012
#[test]
fn a_pilot_word_is_taken_by_the_pilot_of_the_aircraft_and_read_back_after_five_seconds() {
    assert_eq!(RESPONSE_DELAY_MS, 5_000);
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    let shown = trainer
        .pilot_entry(0xABC101, PilotEntry::Heading(180))
        .unwrap();
    assert_eq!(shown, "TRN101 HEADING 180");
    let entered_at = trainer.now_ms();
    let mut said_at = None;
    for _ in 0..12 {
        trainer.next_batch().unwrap();
        if let Some(text) = trainer.take_said().first() {
            said_at = Some((trainer.now_ms(), text.clone()));
            break;
        }
    }
    let (at, text) = said_at.expect("the pilot read it back");
    assert_eq!(text, "TRN101 HEADING 180");
    // Not before the delay, and at the cutoff that reaches it.
    assert_eq!(at - entered_at, RESPONSE_DELAY_MS);
}

// REQ: OA-TRN-012
#[test]
fn speed_and_resume_words_are_shown_by_name_and_an_unknown_aircraft_is_refused() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    assert_eq!(
        trainer
            .pilot_entry(0xABC102, PilotEntry::Speed(210))
            .unwrap(),
        "TRN102 SPEED 210"
    );
    assert_eq!(
        trainer.pilot_entry(0xABC102, PilotEntry::Resume).unwrap(),
        "TRN102 RESUME"
    );
    let refused = trainer
        .pilot_entry(0xABC999, PilotEntry::Resume)
        .unwrap_err();
    assert_eq!(refused, "no training aircraft at that address");
}

// REQ: OA-TRN-012
#[test]
fn the_words_of_the_pilot_are_read_with_the_demos_grammar_and_bounds() {
    assert_eq!(
        parse_pilot(&["HEADING", "90"]),
        Some(Ok(PilotEntry::Heading(90)))
    );
    assert_eq!(
        parse_pilot(&["HEADING", "360"]),
        Some(Ok(PilotEntry::Heading(0)))
    );
    assert!(matches!(parse_pilot(&["HEADING", "0"]), Some(Err(_))));
    assert!(matches!(parse_pilot(&["HEADING", "361"]), Some(Err(_))));
    assert!(matches!(parse_pilot(&["HEADING"]), Some(Err(_))));
    assert_eq!(
        parse_pilot(&["SPEED", "100"]),
        Some(Ok(PilotEntry::Speed(100)))
    );
    assert_eq!(
        parse_pilot(&["SPEED", "500"]),
        Some(Ok(PilotEntry::Speed(500)))
    );
    assert!(matches!(parse_pilot(&["SPEED", "99"]), Some(Err(_))));
    assert!(matches!(parse_pilot(&["SPEED", "501"]), Some(Err(_))));
    assert_eq!(parse_pilot(&["RESUME"]), Some(Ok(PilotEntry::Resume)));
    assert!(matches!(parse_pilot(&["RESUME", "NOW"]), Some(Err(_))));
    // Any other word is not the pilot's and is left to the console's grammar.
    assert_eq!(parse_pilot(&["SELECT", "ABC101"]), None);
    assert_eq!(parse_pilot(&[]), None);
    assert_eq!(pilot_word(Ok(PilotEntry::Heading(1))), "HEADING");
    assert_eq!(pilot_word(Ok(PilotEntry::Speed(100))), "SPEED");
    assert_eq!(pilot_word(Ok(PilotEntry::Resume)), "RESUME");
    // A line past a bound keeps its word, and is told the grammar's own reason.
    assert_eq!(read_pilot(&["HEADING", "0"]), Some(Err("HEADING")));
    assert_eq!(read_pilot(&["SPEED", "501"]), Some(Err("SPEED")));
    assert_eq!(read_pilot(&["RESUME", "NOW"]), Some(Err("RESUME")));
    assert_eq!(read_pilot(&["SELECT", "ABC101"]), None);
    assert_eq!(pilot_word(Err("SPEED")), "SPEED");
    assert_eq!(pilot_reason("HEADING"), "HEADING requires 1 to 360 degrees");
    assert_eq!(pilot_reason("SPEED"), "SPEED requires 100 to 500 knots");
    assert_eq!(pilot_reason("RESUME"), "RESUME takes no argument");
}

// REQ: OA-TRN-013
#[test]
fn an_altitude_entry_is_given_to_the_pilot_who_flies_it_after_five_seconds() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::SetAssignedAltitude(30_000));
    let entered_at = trainer.now_ms();
    assert!(trainer.take_said().is_empty());
    let mut heard = None;
    for _ in 0..12 {
        trainer.next_batch().unwrap();
        if let Some(text) = trainer.take_said().first() {
            heard = Some((trainer.now_ms(), text.clone()));
            break;
        }
    }
    let (at, text) = heard.expect("the pilot read it back");
    assert_eq!(text, "TRN101 CLIMBING 30000");
    assert_eq!(at - entered_at, RESPONSE_DELAY_MS);
}

// REQ: OA-TRN-013
#[test]
fn an_interim_altitude_is_flown_as_an_assigned_one_and_other_entries_are_not_answered() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC102, Intent::SetInterimAltitude(8_000));
    trainer.note_entry(0xABC101, Intent::ClearAssignedAltitude);
    trainer.note_entry(0xABC101, Intent::AcceptHandoff(1));
    let mut heard = Vec::new();
    for _ in 0..12 {
        trainer.next_batch().unwrap();
        heard.extend(trainer.take_said());
    }
    assert_eq!(heard, ["TRN102 DESCENDING 8000"]);
}

// REQ: OA-TRN-015
#[test]
fn an_altitude_outside_the_sector_is_refused_by_the_pilot_at_exactly_its_bounds() {
    let say = |ft: i32| {
        let mut trainer = Trainer::new(&scenario());
        trainer.next_batch().unwrap();
        trainer.note_entry(0xABC101, Intent::SetAssignedAltitude(ft));
        trainer.take_said()
    };
    assert_eq!(say(45_001), ["TRN101 UNABLE: ALTITUDE OUTSIDE THE SECTOR"]);
    assert_eq!(say(-1), ["TRN101 UNABLE: ALTITUDE OUTSIDE THE SECTOR"]);
    // The bounds are the pilot's: said nothing now, and read back later.
    assert!(say(45_000).is_empty());
    assert!(say(0).is_empty());
}

// REQ: OA-TRN-015
#[test]
fn a_pilot_with_four_clearances_waiting_is_busy_for_a_fifth() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    for ft in [21_000, 22_000, 23_000, 24_000] {
        trainer.note_entry(0xABC101, Intent::SetAssignedAltitude(ft));
    }
    assert!(trainer.take_said().is_empty());
    trainer.note_entry(0xABC101, Intent::SetAssignedAltitude(25_000));
    assert_eq!(trainer.take_said(), ["TRN101 UNABLE: PILOT BUSY"]);
}

// REQ: OA-TRN-014
#[test]
fn a_handoff_offered_is_accepted_by_the_neighbour_at_exactly_ten_seconds() {
    assert_eq!(HANDOFF_ACCEPT_DELAY_MS, 10_000);
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    let views = [view(0xABC101), view(0xABC102)];
    let mut due_at = None;
    for _ in 0..20 {
        let due = trainer.due_acceptances(&views, 7, 3, 8);
        if !due.is_empty() {
            due_at = Some((trainer.now_ms() + STEP_MS, due));
            break;
        }
        trainer.next_batch().unwrap();
    }
    let (cutoff, due) = due_at.expect("the neighbour accepted");
    // The acceptance is queued for the cutoff 10 s after the entry's own, not one cutoff before.
    assert_eq!(cutoff, START_MS + HANDOFF_ACCEPT_DELAY_MS);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].request.intent, Intent::AcceptHandoff(2));
    assert_eq!(due[0].request.actor_unit, 2);
    assert_eq!(due[0].identity.aircraft_address, 0xABC101);
    assert_eq!(due[0].request.view_sequence, 7);
    assert_eq!(due[0].ordinal, 3);
    // Taken once: nothing is due again.
    assert!(trainer.due_acceptances(&views, 7, 4, 8).is_empty());
}

// REQ: OA-TRN-014
#[test]
fn a_handoff_cancelled_or_not_to_a_position_is_never_accepted() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    trainer.note_entry(0xABC101, Intent::CancelHandoff(2));
    trainer.note_entry(0xABC102, Intent::OfferHandoff(0));
    trainer.note_entry(0xABC102, Intent::OfferHandoff(3));
    let views = [view(0xABC101), view(0xABC102)];
    // Past the time a wrongly kept offer would be given up and said dropped.
    for _ in 0..45 {
        assert!(trainer.due_acceptances(&views, 1, 1, 8).is_empty());
        trainer.next_batch().unwrap();
    }
    assert!(trainer.take_said().is_empty());
}

// REQ: OA-TRN-014
#[test]
fn a_second_offer_starts_the_ten_seconds_again() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    for _ in 0..5 {
        trainer.next_batch().unwrap();
    }
    trainer.note_entry(0xABC101, Intent::OfferHandoff(1));
    let views = [view(0xABC101)];
    let mut at = None;
    for _ in 0..30 {
        let due = trainer.due_acceptances(&views, 1, 1, 8);
        if let Some(command) = due.first() {
            at = Some((trainer.now_ms() + STEP_MS, command.request.intent));
            break;
        }
        trainer.next_batch().unwrap();
    }
    let (cutoff, intent) = at.unwrap();
    assert_eq!(intent, Intent::AcceptHandoff(1));
    assert_eq!(cutoff, START_MS + 5 * STEP_MS + HANDOFF_ACCEPT_DELAY_MS);
}

// REQ: OA-TRN-014
#[test]
fn an_acceptance_waits_when_the_queue_has_no_room_and_is_made_when_it_has() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    let views = [view(0xABC101)];
    for _ in 0..12 {
        trainer.next_batch().unwrap();
    }
    assert!(trainer.due_acceptances(&views, 1, 1, 0).is_empty());
    assert_eq!(trainer.due_acceptances(&views, 1, 1, 1).len(), 1);
}

// REQ: OA-TRN-014
#[test]
fn an_acceptance_for_a_flight_not_in_view_is_tried_again_for_thirty_seconds_then_said_dropped() {
    assert_eq!(HANDOFF_GIVE_UP_MS, 30_000);
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    let due_ms = START_MS + HANDOFF_ACCEPT_DELAY_MS;
    let mut dropped_at = None;
    for _ in 0..60 {
        assert!(trainer.due_acceptances(&[], 1, 1, 8).is_empty());
        let next_ms = trainer.now_ms() + STEP_MS;
        let said = trainer.take_said();
        if !said.is_empty() {
            assert_eq!(said, ["TRN101 HANDOFF NOT ACCEPTED, FLIGHT NOT IN VIEW"]);
            dropped_at = Some(next_ms);
            break;
        }
        trainer.next_batch().unwrap();
    }
    // Exactly 30 s past its time is still tried; one cutoff more is the end.
    assert_eq!(dropped_at, Some(due_ms + HANDOFF_GIVE_UP_MS + STEP_MS));
    // Dropped for good: a view that holds the flight later makes no acceptance.
    assert!(trainer
        .due_acceptances(&[view(0xABC101)], 1, 1, 8)
        .is_empty());
}

// REQ: OA-TRN-014
#[test]
fn an_acceptance_for_a_flight_in_view_but_unbound_is_not_made_from_an_unbound_view() {
    let mut trainer = Trainer::new(&scenario());
    trainer.next_batch().unwrap();
    trainer.note_entry(0xABC101, Intent::OfferHandoff(2));
    for _ in 0..12 {
        trainer.next_batch().unwrap();
    }
    let mut unbound = view(0xABC101);
    unbound.identity_present = 0;
    assert!(trainer.due_acceptances(&[unbound], 1, 1, 8).is_empty());
    let mut stale = view(0xABC101);
    stale.generation = 0;
    assert!(trainer.due_acceptances(&[stale], 1, 1, 8).is_empty());
    assert_eq!(trainer.due_acceptances(&[view(0xABC101)], 1, 1, 8).len(), 1);
}

// REQ: OA-TRN-003
#[test]
fn a_velocity_is_east_and_north_in_millimetres_a_second() {
    let fix = |speed_kt: u16, heading: u16| Fix {
        at_ms: 0,
        lat_e7: 0,
        lon_e7: 0,
        altitude_ft: 0,
        ground_speed_dkt: speed_kt * 10,
        track_ddeg: heading * 10,
        vertical_rate_fpm: 0,
    };
    // 360 knots is 185.2 m a second.
    let (east, north) = velocity_mmps(&fix(360, 90));
    assert_eq!((east, north), (185_200, 0));
    let (east, north) = velocity_mmps(&fix(360, 0));
    assert_eq!((east, north), (0, 185_200));
    let (east, north) = velocity_mmps(&fix(360, 180));
    assert!(east.abs() <= 1 && north == -185_200);
}

// REQ: OA-TRN-013
#[test]
fn only_the_entries_a_frame_accepted_are_paired_with_their_commands() {
    use crate::commands::Dispatch;
    let selected = |address: u32| selected_target(&[view(address)], address, 1).unwrap();
    let make = |address: u32, intent: Intent, ordinal: u64| {
        make_command(selected(address), 1, intent, ordinal).unwrap()
    };
    let queued = [
        make(0xABC101, Intent::SetAssignedAltitude(30_000), 1),
        make(0xABC102, Intent::SetAssignedAltitude(11_000), 2),
        make(0xABC101, Intent::SetInterimAltitude(15_000), 3),
    ];
    let dispatch =
        |command: &PendingCommand, refusal: &str, ticket: bool, accepted: bool| Dispatch {
            input_sequence: 1,
            request: command.request,
            outcome: None,
            refusal: refusal.to_owned(),
            preview: String::new(),
            result: if accepted {
                oa_display::interaction::ENTRY_MESSAGES.accepted.to_owned()
            } else {
                "REFUSED".to_owned()
            },
            audit_sequence: None,
            terminal_failure: false,
            pending_ticket: ticket.then_some(1),
            unrecorded: 0,
        };
    let dispatches = [
        dispatch(&queued[0], "", false, true),
        dispatch(&queued[1], "no", false, true),
        dispatch(&queued[2], "", true, true),
    ];
    let accepted = accepted_entries(&queued, &dispatches);
    assert_eq!(accepted.len(), 1);
    assert_eq!(
        accepted[0].request.intent,
        Intent::SetAssignedAltitude(30_000)
    );
}

// Presentation, log and replay: the mode in the engine.

use crate::input_log::{
    decode_input, encode_input, replay_log_with, Evidence, InputSide, LogInput, LoggedSession,
};
use crate::runtime::{
    regional_session_mode, regional_set_session_mode, regional_step, RegionalRuntime,
};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display_interface as dif;

const SEED: u64 = 20_261_221;

fn dense_runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).unwrap()
}

fn load() -> ScaleLoad {
    ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 12,
        variant: LoadVariant::Dense,
    })
}

fn step_input(load: &ScaleLoad, second: u32) -> LogInput {
    LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: crate::entry_audit::Stamp {
            wall_ms: 1_700_000_000_000 + i64::from(second) * 1000,
            monotonic_ns: u64::from(second) * 1_000_000_000,
        },
    }
}

/// The frames of `seconds` cutoffs of the load, in the mode given (none leaves the default).
fn frames_in(mode: Option<SessionMode>, seconds: u32) -> Vec<dif::PresentationFrame> {
    let load = load();
    let mut runtime = dense_runtime();
    if let Some(mode) = mode {
        regional_set_session_mode(&mut runtime, mode).unwrap();
    }
    (1..=seconds)
        .map(|second| {
            regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
            runtime.presentation_frame().unwrap().clone()
        })
        .collect()
}

// REQ: OA-REG-125
#[test]
fn a_training_record_is_tag_50_with_no_body_and_is_read_back() {
    assert_eq!(TRAINING_RECORD_KIND, 50);
    assert_eq!(encode_input(&LogInput::Training).unwrap(), (50, vec![]));
    assert_eq!(decode_input(50, &[]).unwrap(), LogInput::Training);
    // A body the record does not have is refused, not skipped.
    assert!(decode_input(50, &[0]).is_err());
    // The tag after it is not a record of this log.
    assert!(decode_input(51, &[]).is_err());
}

// REQ: OA-REG-125, OA-TRN-001, OA-TRN-011
#[test]
fn the_mode_in_the_log_is_in_the_first_frame_and_a_replay_of_the_log_is_in_it_too() {
    let load = load();
    let dir = std::env::temp_dir().join(format!("oa-training-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut live = LoggedSession::new(dense_runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    *live.side_mut() = InputSide::in_dir(&dir);
    let mut evidence = Vec::new();
    let inputs = [
        LogInput::Training,
        step_input(&load, 1),
        step_input(&load, 2),
    ];
    for input in &inputs {
        evidence.push(live.apply(input).unwrap().evidence);
    }
    assert_eq!(evidence[0], Evidence::Done("session training".into()));
    // A second choice, after the cutoffs, is refused and the mode stands.
    let refused = regional_set_session_mode(&mut live.runtime, SessionMode::Training).unwrap_err();
    assert!(refused.contains("cannot change while running"), "{refused}");
    assert_eq!(regional_session_mode(&live.runtime), SessionMode::Training);
    let first = live.runtime.presentation_frame().unwrap().statuses[0];
    assert_eq!(first.kind, dif::STATUS_TRAINING);
    let bytes = live.into_log().into_inner();
    // The replay is in training before its first cutoff, gives the same evidence, and the same
    // frame says TRAINING.
    let mut fresh = dense_runtime();
    let mut side = InputSide::in_dir(&dir);
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    assert_eq!(regional_session_mode(&fresh), SessionMode::Training);
    assert_eq!(
        fresh.presentation_frame().unwrap().statuses[0].kind,
        dif::STATUS_TRAINING
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-125, OA-TRN-001
#[test]
fn a_mode_chosen_after_the_first_cutoff_is_refused_and_the_session_stays_live() {
    let load = load();
    let mut runtime = dense_runtime();
    regional_step(&mut runtime, &load.batch(1).unwrap()).unwrap();
    let refused = regional_set_session_mode(&mut runtime, SessionMode::Training).unwrap_err();
    assert!(refused.contains("cannot change while running"), "{refused}");
    assert_eq!(regional_session_mode(&runtime), SessionMode::Live);
    regional_step(&mut runtime, &load.batch(2).unwrap()).unwrap();
    assert!(runtime
        .presentation_frame()
        .unwrap()
        .statuses
        .iter()
        .all(|s| s.kind != dif::STATUS_TRAINING));
    // Chosen twice before any cutoff: the second is refused too.
    let mut twice = dense_runtime();
    regional_set_session_mode(&mut twice, SessionMode::Training).unwrap();
    assert!(regional_set_session_mode(&mut twice, SessionMode::Live).is_err());
    assert_eq!(regional_session_mode(&twice), SessionMode::Training);
}

// REQ: OA-REG-126, OA-TRN-004, OA-DSP-195
#[test]
fn a_training_session_says_training_first_and_a_live_one_says_nothing() {
    let training = frames_in(Some(SessionMode::Training), 6);
    let live = frames_in(None, 6);
    assert_eq!(training.len(), 6);
    for frame in &training {
        let first = &frame.statuses[0];
        assert_eq!(first.kind, dif::STATUS_TRAINING);
        assert_eq!(first.flags, dif::FLAG_REQUIRED);
        assert_eq!(first.next_step, dif::STEP_NONE);
        assert_eq!(first.subject, 0);
        assert_eq!(first.msg, 763);
        assert_eq!(first.text.as_str(), "TRAINING");
        assert_eq!(
            frame
                .statuses
                .iter()
                .filter(|s| s.kind == dif::STATUS_TRAINING)
                .count(),
            1
        );
    }
    for frame in &live {
        assert!(frame
            .statuses
            .iter()
            .all(|s| s.kind != dif::STATUS_TRAINING));
    }
}

// REQ: OA-TRN-020
#[test]
fn a_training_frame_differs_from_a_live_frame_of_the_same_traffic_by_the_one_status() {
    let training = frames_in(Some(SessionMode::Training), 6);
    let live = frames_in(None, 6);
    for (t, l) in training.iter().zip(&live) {
        let others = |frame: &dif::PresentationFrame| {
            frame
                .statuses
                .iter()
                .filter(|s| s.kind != dif::STATUS_TRAINING)
                .map(|s| {
                    (
                        s.kind,
                        s.subject,
                        s.flags,
                        s.msg,
                        s.text.as_str().to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(others(t), others(l));
        assert_eq!(t.statuses.len(), l.statuses.len() + 1);
        assert_eq!(format!("{:?}", t.tracks), format!("{:?}", l.tracks));
        assert_eq!(format!("{:?}", t.alerts), format!("{:?}", l.alerts));
        assert_eq!(format!("{:?}", t.flights), format!("{:?}", l.flights));
        assert_eq!(format!("{:?}", t.lists), format!("{:?}", l.lists));
    }
}

// REQ: OA-TRN-018
#[test]
fn the_traffic_kept_stops_growing_at_eight_mebibytes_and_the_run_goes_on() {
    let text = format!("{HEADER}{}", {
        let mut all = String::new();
        for i in 0..MAX_AIRCRAFT {
            all.push_str(&line(
                &format!("T{i:03}"),
                &format!("{:X}", i + 1),
                10_000,
                250,
                90,
                1,
            ));
        }
        all
    });
    let mut trainer = Trainer::new(&parse_scenario(text.as_bytes()).unwrap());
    let mut sizes = Vec::new();
    let mut cutoffs = 0usize;
    while cutoffs < 3_000 {
        trainer.next_batch().unwrap();
        cutoffs += 1;
        sizes.push(trainer.recording_text().len());
        assert!(trainer.recording_text().len() <= MAX_KEPT_BYTES);
    }
    // It filled: the size stopped growing while cutoffs went on being made.
    let last = *sizes.last().unwrap();
    assert!(last > MAX_KEPT_BYTES - 32 * 1024, "{last}");
    assert_eq!(sizes[sizes.len() - 2], last);
    assert_eq!(trainer.built(), 3_000);
}

// REQ: OA-TRN-019
#[test]
fn the_pilot_model_is_a_product_package_and_the_session_links_no_measurement_tool() {
    let pilot = include_str!("../../../crates/oa-pilot-sim/Cargo.toml");
    assert!(pilot.contains("role = \"product\""), "{pilot}");
    assert!(!pilot.contains("role = \"demo\""));
    // What a product program links: every dependency table but the one for tests.
    let mut linked = false;
    let session: Vec<&str> = include_str!("../Cargo.toml")
        .lines()
        .filter(|line| {
            if line.starts_with('[') {
                linked = line.contains("dependencies") && !line.contains("dev-dependencies");
            }
            linked && !line.starts_with('#')
        })
        .collect();
    assert!(session.iter().any(|l| l.starts_with("oa-pilot-sim = ")));
    // The simulator is built here, not taken from the measurement tool.
    assert!(!session.iter().any(|l| l.contains("oa-sensorsim")));
}

// REQ: OA-TRN-010
#[test]
fn the_traffic_kept_reads_as_one_recording_once_its_marker_is_taken_off_and_not_before() {
    let mut trainer = Trainer::new(&scenario());
    for _ in 0..6 {
        trainer.next_batch().unwrap();
    }
    let text = trainer.recording_text().to_owned();
    // Taken as a recording of a live source it would be refused for its marker; without the marker
    // it is the six cutoffs the simulator made, each source's sequence rising across them.
    let live = text.replacen("SIMULATED\t1\n", "", 1);
    let batches = crate::operator::parse_recording(live.as_bytes()).unwrap();
    assert_eq!(batches.len(), 6);
    assert_eq!(batches[0].events.len(), 12);
    assert!(batches[1..].iter().all(|b| b.events.len() == 2));
    assert!(crate::operator::parse_recording(text.as_bytes()).is_err());
    // The reader that sets bad rows aside refuses the whole of it too.
    let mut aside = crate::operator::SetAsideRows::default();
    assert!(crate::operator::parse_recording_set_aside(text.as_bytes(), &mut aside).is_err());
    assert!(aside.rows.is_empty());
}

// Every product file that reads rows of a recording takes its bytes from the one step that refuses
// simulated input. A file added with a row parser and without that step fails here.
// REQ: OA-TRN-008
#[test]
fn every_reader_of_a_recording_takes_its_bytes_from_the_step_that_refuses_simulated_input() {
    // Each parses rows that no file given to a session holds: the re-export, the tests inside
    // these two modules, and the load the measurement builds itself.
    const NO_RECORDING: [&str; 5] = [
        "lib.rs",
        "route.rs",
        "runtime.rs",
        "surveillance.rs",
        "scale_load.rs",
    ];
    let mut dirs = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut readers = 0;
    while let Some(dir) = dirs.pop() {
        // seal-allow: test lists this crate's own source files
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                dirs.push(path);
            } else if !name.ends_with("_tests.rs") && !NO_RECORDING.contains(&name.as_str()) {
                // seal-allow: test reads this crate's own source files
                let text = std::fs::read_to_string(&path).unwrap();
                if text.contains("parse_event_line") {
                    readers += 1;
                    // Calls in code, not the name in a comment; the console has two (its start and
                    // its reader).
                    let calls = text
                        .lines()
                        .filter(|l| !l.trim_start().starts_with("//"))
                        .filter(|l| l.contains("live_recording_bytes("))
                        .count();
                    assert_eq!(calls, 1 + usize::from(name == "operator.rs"), "{name}");
                }
            }
        }
    }
    // The console's reader, the headless session and the evidence run.
    assert_eq!(readers, 3);
}

/// The bytes of a log whose second record is the mode of a training session.
fn misplaced_log() -> Vec<u8> {
    let mut session =
        crate::input_log::LoggedSession::new(dense_runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    session
        .apply(&LogInput::RefuseUnlisted { rows: 0 })
        .unwrap();
    session.apply(&LogInput::Training).unwrap();
    session.into_log().into_inner()
}

// REQ: OA-TRN-001, OA-REG-125
#[test]
fn a_training_record_that_is_not_first_refuses_the_log_at_replay_resume_and_export() {
    let bytes = misplaced_log();
    let named = crate::input_log::TRAINING_NOT_FIRST;
    let fault = crate::input_log::replay_log(&mut dense_runtime(), &bytes).unwrap_err();
    assert_eq!((fault.record, fault.reason.as_str()), (1, named));
    // Recovery does not cut it off as a torn end.
    let fault = crate::input_log_recover::recover_prefix(&bytes[..], bytes.len() as u64)
        .expect_err("refused, not cut");
    assert_eq!(fault.reason, named);

    let dir = std::env::temp_dir().join(format!("oa-training-misplaced-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let old = dir.join("old.oalog");
    std::fs::write(&old, &bytes).unwrap();
    std::fs::write(crate::log_lock::lock_path(&old), "").unwrap();
    let mut runtime = dense_runtime();
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime);
    let new = crate::input_log_file::FileLog::create(&dir.join("new.oalog"), adaptation).unwrap();
    let refused = crate::input_log_recover::resume(&old, None, new, &mut runtime)
        .map(|_| ())
        .unwrap_err();
    assert!(refused.contains(named), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-TRN-008, OA-TRN-010
#[test]
fn the_log_of_a_training_run_is_not_resumed_as_a_live_run_and_nothing_is_written_beside_it() {
    let mut session =
        crate::input_log::LoggedSession::new(dense_runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    session.apply(&LogInput::Training).unwrap();
    let dir = std::env::temp_dir().join(format!("oa-training-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let old = dir.join("old.oalog");
    std::fs::write(&old, session.into_log().into_inner()).unwrap();
    std::fs::write(crate::log_lock::lock_path(&old), "").unwrap();
    let mut runtime = dense_runtime();
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime);
    let new = crate::input_log_file::FileLog::create(&dir.join("new.oalog"), adaptation).unwrap();
    let refused = crate::input_log_recover::resume(&old, None, new, &mut runtime)
        .map(|_| ())
        .unwrap_err();
    assert!(
        refused.starts_with("A LIVE SESSION REFUSES SIMULATED INPUT: "),
        "{refused}"
    );
    assert_eq!(regional_session_mode(&runtime), SessionMode::Live);
    assert!(!dir.join("old.oalog.recovery").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// The smallest scope the engine accepts for a drawn frame is the strip's width by the status
// plan's height; the first row of the banner holds the word there, whole.
// REQ: OA-TRN-004, OA-DSP-193
#[test]
fn the_smallest_scope_the_engine_accepts_holds_the_training_word_on_the_first_banner_line() {
    use oa_display::core::status_strip::{
        regional_status_plan, regional_strip_minimum_width, RegionalStripProfile, StatusStripRow,
    };
    let width = regional_strip_minimum_width(RegionalStripProfile {
        max_data_blocks: profile_for(true).surveillance.max_tracks,
        msaw_marker_budget: None,
        final_monitor_marker_budget: None,
    })
    .unwrap();
    let plan = regional_status_plan().unwrap();
    let height = plan.minimum_frame_height_with_selection().unwrap();
    assert!(width <= crate::surveillance::FRAME_WIDTH);
    assert!(height <= crate::surveillance::FRAME_HEIGHT);
    let row = plan.row(StatusStripRow::Safety(0)).unwrap();
    let ink = row.bounds_for(TRAINING_TEXT).unwrap();
    assert!(ink.x0 >= 0 && ink.y0 >= 0, "{ink:?}");
    assert!(
        ink.x1 <= i32::try_from(width).unwrap() && ink.y1 <= i32::try_from(height).unwrap(),
        "{ink:?} in {width}x{height}"
    );
}
