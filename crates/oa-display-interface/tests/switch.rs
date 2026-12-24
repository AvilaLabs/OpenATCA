//! The rule of an engine that goes on for another, as a display keeps it (OA-DIF-063).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_display_interface as dif;

fn frame(sequence: u64, at_s: i64, answered: &[u64]) -> dif::PresentationFrame {
    let result = |&entry_seq: &u64| dif::EntryResult {
        entry_seq,
        channel: dif::ENTRY_CHANNEL_CONSOLE,
        state: dif::ENTRY_ACCEPTED,
        ..Default::default()
    };
    let mut out = dif::PresentationFrame {
        entries: answered.iter().map(result).collect(),
        ..Default::default()
    };
    out.header.sequence = sequence;
    out.header.engine_time_ns = at_s * 1_000_000_000;
    out
}

// REQ: OA-DIF-063
#[test]
fn only_an_entry_the_engine_that_went_on_left_unanswered_for_ten_seconds_is_not_made() {
    let mut held = dif::SwitchEntries::default();
    held.take(&frame(7, 1, &[]));
    for seq in [1, 2, 3] {
        held.entered(seq);
    }
    // Frames of the same engine, however late, make nothing of them.
    held.take(&frame(8, 60, &[]));
    held.take(&frame(7 + dif::SWITCH_STEP, 90, &[]));
    assert!(held.not_made.is_empty(), "one short of the step");
    let on = 7 + 2 * dif::SWITCH_STEP;
    held.take(&frame(on, 100, &[2]));
    // One made to the engine that went on is its own to answer.
    held.entered(4);
    held.take(&frame(on + 1, 109, &[]));
    assert!(held.not_made.is_empty());
    held.take(&frame(on + 2, 110, &[3]));
    assert_eq!(held.not_made, [1]);
    // A lower number is an engine that began without the log, which says nothing.
    held.entered(5);
    held.take(&frame(1, 200, &[]));
    held.take(&frame(2, 300, &[]));
    assert_eq!(held.not_made, [1]);
}
