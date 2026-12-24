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
