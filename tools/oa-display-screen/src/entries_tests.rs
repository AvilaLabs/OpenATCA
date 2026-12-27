#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

const NAME: [u8; 8] = *b"SMITH\0\0\0";

fn frame(results: &[(u64, u8)]) -> dif::PresentationFrame {
    let result = |&(entry_seq, state): &(u64, u8)| dif::EntryResult {
        entry_seq,
        channel: dif::ENTRY_CHANNEL_CONSOLE,
        state,
        text: dif::Text::from_str_clipped("THE ENGINE'S WORDS").0,
        ..Default::default()
    };
    dif::PresentationFrame {
        entries: results.iter().map(result).collect(),
        ..Default::default()
    }
}

/// Enters `line` with an engine there, and returns the request it was sent as.
fn enter(entries: &mut Entries, line: &str) -> dif::EntryRequest {
    let mut sent = Vec::new();
    entries.enter(line, &mut |bytes| {
        sent.push(bytes.to_vec());
        true
    });
    assert_eq!(sent.len(), 1, "{line}: {}", entries.words());
    dif::decode_request(&sent[0]).unwrap()
}

// REQ: OA-DIF-058
// Derivation: number = display 3 shifted by 44 bits, plus the start in milliseconds, plus one an entry. The
// claim is position 0 until the engine has taken ACTOR 1, and has no name until it has taken the sign-in.
#[test]
fn an_entry_claims_the_position_and_the_name_the_engine_has_taken() {
    let mut entries = Entries::new(3, 1000).unwrap();
    let first = enter(&mut entries, "ACTOR 1");
    assert_eq!(first.display_seq, (3 << 44) + 1000);
    assert_eq!((first.position, first.principal), (0, [0; 8]));
    // A result of another display's entry of the same moment changes nothing here.
    entries.take(&frame(&[((4 << 44) + 1000, dif::ENTRY_ACCEPTED)]), 0);
    assert_eq!(enter(&mut entries, "SIGNIN 1 SMITH").position, 0);
    entries.take(&frame(&[(first.display_seq, dif::ENTRY_ACCEPTED)]), 0);
    let before = enter(&mut entries, "SELECT ABC101");
    assert_eq!((before.position, before.principal), (1, [0; 8]));
    entries.take(&frame(&[(first.display_seq + 1, dif::ENTRY_ACCEPTED)]), 0);
    let after = enter(&mut entries, "SELECT ABC101");
    assert_eq!((after.position, after.principal), (1, NAME));
    entries.lost();
    // The next engine keeps the sign-in from the log, and has no position for the display yet.
    assert_eq!(enter(&mut entries, "SELECT ABC101").position, 0);
}

// REQ: OA-DIF-058
#[test]
fn an_entry_with_no_answer_after_a_break_is_said_not_to_be_confirmed_and_is_not_sent_again() {
    let mut entries = Entries::new(1, 0).unwrap();
    let answered = enter(&mut entries, "SELECT ABC101").display_seq;
    enter(&mut entries, "ASSIGNED 15000");
    entries.lost();
    entries.take(&frame(&[(answered, dif::ENTRY_ACCEPTED)]), 0);
    // An entry made after the break is not in doubt.
    let later = enter(&mut entries, "ACTOR 1").display_seq;
    entries.take(&frame(&[]), 0);
    assert_eq!(entries.words(), format!("ASSIGNED 15000 {NOT_CONFIRMED}"));
    entries.take(&frame(&[(later, dif::ENTRY_ACCEPTED)]), 0);
    assert_eq!(entries.words(), "THE ENGINE'S WORDS");
    // A frame dropped for a slow display may have held the answer.
    enter(&mut entries, "UNDO");
    entries.take(&frame(&[]), 1);
    entries.take(&frame(&[]), 0);
    assert_eq!(entries.words(), format!("UNDO {NOT_CONFIRMED}"));
}

// Derivation: the frames after it say each result again. Neither one of a closed entry nor one of an entry
// that still waits takes the words from the entry made since, and what waits no more is news once.
// REQ: OA-DIF-011, OA-DIF-058
#[test]
fn a_result_said_again_does_not_take_the_words_from_a_later_entry() {
    let mut entries = Entries::new(1, 0).unwrap();
    let closed = enter(&mut entries, "SELECT ABC101").display_seq;
    entries.take(&frame(&[(closed, dif::ENTRY_ACCEPTED)]), 0);
    assert_eq!(entries.words(), "THE ENGINE'S WORDS");
    let waits = enter(&mut entries, "ASSIGNED 15000").display_seq;
    entries.take(&frame(&[(closed, dif::ENTRY_ACCEPTED)]), 0);
    assert_eq!(entries.words(), "ASSIGNED 15000: SENT");
    let recording = (waits, dif::ENTRY_RECORDING);
    entries.take(&frame(&[(closed, dif::ENTRY_ACCEPTED), recording]), 0);
    assert_eq!(entries.words(), "THE ENGINE'S WORDS");
    enter(&mut entries, "UNDO");
    entries.take(&frame(&[recording]), 0);
    assert_eq!(entries.words(), "UNDO: SENT");
    entries.take(&frame(&[(waits, dif::ENTRY_ACCEPTED)]), 0);
    assert_eq!(entries.words(), "THE ENGINE'S WORDS");
}

// REQ: OA-DIF-058
#[test]
fn an_entry_made_with_no_engine_is_said_not_to_be_sent_and_is_not_held() {
    let mut entries = Entries::new(1, 0).unwrap();
    entries.enter("SELECT ABC101", &mut |_| false);
    assert_eq!(entries.words(), NOT_SENT);
    entries.take(&frame(&[]), 0);
    entries.take(&frame(&[]), 0);
    assert_eq!(entries.words(), NOT_SENT);
    assert_eq!(enter(&mut entries, "ACTOR 1").display_seq, 1 << 44);
}

// REQ: OA-DIF-058
#[test]
fn a_view_and_a_tool_are_not_sent_and_the_controller_reads_why_nothing_moves() {
    let mut entries = Entries::new(1, 0).unwrap();
    for line in ["RANGE 60", "HALO ABC101 5"] {
        entries.enter(line, &mut |_| panic!("{line} was sent"));
        assert_eq!(entries.words(), NOT_HERE, "{line}");
    }
}

/// The frame numbered `sequence`, `at_s` seconds of the engine's time.
fn numbered(sequence: u64, at_s: i64, results: &[(u64, u8)]) -> dif::PresentationFrame {
    let mut out = frame(results);
    out.header.sequence = sequence;
    out.header.engine_time_ns = at_s * 1_000_000_000;
    out
}

// REQ: OA-DIF-063
#[test]
fn an_entry_the_engine_that_went_on_does_not_answer_for_in_ten_seconds_is_shown_as_not_made() {
    // Derivation: the engine dies with three entries unanswered. The one that goes on is 2^20 frames on,
    // answers for one in its first frame and for one in its second, and never for the third.
    let mut entries = Entries::new(1, 0).unwrap();
    entries.take(&numbered(5, 1, &[]), 0);
    let actor = enter(&mut entries, "ACTOR 1").display_seq;
    let asked = enter(&mut entries, "ASSIGNED 15000").display_seq;
    enter(&mut entries, "UNDO");
    entries.lost();
    let on = 5 + dif::SWITCH_STEP;
    entries.take(&numbered(on, 100, &[(actor, dif::ENTRY_ACCEPTED)]), 0);
    entries.take(&numbered(on + 1, 101, &[(asked, dif::ENTRY_REFUSED)]), 0);
    entries.take(&numbered(on + 2, 109, &[]), 0);
    assert_eq!(entries.not_made(), "");
    assert_eq!(entries.words(), "THE ENGINE'S WORDS");
    entries.take(&numbered(on + 3, 110, &[]), 0);
    let said = entries.not_made();
    assert!(said.starts_with(dif::SWITCH_NOT_MADE_WORDS), "{said}");
    assert!(
        said.contains("UNDO") && !said.contains("ASSIGNED"),
        "{said}"
    );
    // The position the engine before took is not this engine's.
    assert_eq!(enter(&mut entries, "SELECT ABC101").position, 0);
    entries.take(&numbered(on + 4, 111, &[]), 0);
    assert_eq!(entries.not_made(), said, "it stands until it is cleared");
    entries.clear_not_made();
    assert_eq!(entries.not_made(), "");
}

// REQ: OA-DIF-063
#[test]
fn an_entry_whose_answer_may_have_been_dropped_is_not_said_to_be_not_made() {
    let mut entries = Entries::new(1, 0).unwrap();
    entries.take(&numbered(5, 1, &[]), 0);
    enter(&mut entries, "UNDO");
    entries.lost();
    let on = 5 + dif::SWITCH_STEP;
    entries.take(&numbered(on, 100, &[]), 0);
    entries.take(&numbered(on + 9, 110, &[]), 8);
    entries.take(&numbered(on + 10, 111, &[]), 0);
    assert_eq!(entries.not_made(), "");
    assert_eq!(entries.words(), format!("UNDO {NOT_CONFIRMED}"));
}
