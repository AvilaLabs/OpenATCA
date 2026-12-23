//! What a replay says of a command whose outcome the log does not hold (OA-REG-116): what is written
//! of it on the entry chain, found by position, action, target and time, and nothing more; and what
//! the chain has to hold for a log to be taken for one that stopped (OA-REG-078).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_audit_core::{Action, Role};

const S: u64 = 1_000_000_000;

fn event(target: &[u8], time_ns: u64) -> Event {
    let (target, target_len) = oa_audit_core::target(target).unwrap();
    let (details, details_len) = oa_audit_core::details(b"X\nresult\taccepted\n").unwrap();
    Event {
        principal: 1,
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    }
}

fn waiting(sequence: Option<u64>) -> Waiting {
    Waiting {
        command: "C".into(),
        position: 1,
        sequence,
        between_cutoffs: true,
        key: Some(Key::of(&event(b"A", 5 * S))),
    }
}

/// The words of the one line about the first of `open`, whose log ends at `ends_s`, when the chain
/// has `records` and `refusals` with its key and the log accounts for `others` of them.
fn said(
    open: &[Option<u64>],
    (records, refusals): (&[u64], &[u64]),
    others: (usize, usize),
    ends_s: i64,
) -> String {
    let open = Open {
        waiting: open.iter().map(|sequence| waiting(*sequence)).collect(),
        queued: Vec::new(),
    };
    let found = |_: &Waiting| Found {
        records: records.to_vec(),
        refusals: refusals.iter().map(|n| (*n, "r".to_owned())).collect(),
        others,
    };
    let chain = Ok(Chain {
        found: open.waiting.iter().map(found).collect(),
        behind: Behind::default(),
    });
    let stopped = StopNote {
        at_ns: Some(9_000_000_000),
        ..StopNote::default()
    };
    let close = Close::InOrder { lost: false };
    let lines = lines(
        &open,
        &chain,
        Some(&stopped),
        close,
        Some(ends_s * 1_000_000_000),
    );
    assert_eq!(lines.len(), open.waiting.len());
    lines[0].clone()
}

const UNKNOWN: &str = "whether it took effect is not known: the log had stopped at 00:00:09";

// Derivation: the rule, case by case. One record and one refusal behind it: refused, with the reason
// and both numbers. One record and no refusal: that, and that the outcome is not known, also of a
// session that closed in order with nothing lost. No record: that. More than one command, record or
// refusal, or a refusal before the record: the chain cannot tell which, with the numbers.
// REQ: OA-REG-116
#[test]
fn one_refusal_is_the_outcome_of_one_command() {
    let one = [None];
    assert_eq!(
        said(&one, (&[2], &[3]), (0, 0), 8),
        "outcome_not_logged\t2\tC\t1\trecorded as 2 and refused as 3: r"
    );
    assert_eq!(
        said(&one, (&[2], &[]), (0, 0), 8),
        format!("outcome_not_logged\t2\tC\t1\trecorded as 2, no refusal on the chain; {UNKNOWN}")
    );
    assert_eq!(
        said(&one, (&[], &[]), (0, 0), 8),
        format!("outcome_not_logged\t-\tC\t1\tno record of its position, action, target and time is on the entry chain; {UNKNOWN}")
    );
    assert!(said(&one, (&[], &[4]), (0, 0), 8).ends_with("and a refusal is, 4: r"));
    let cannot = |commands: usize, records: &str, refusals: &str| {
        format!("the chain cannot tell which: its position, action, target and time are those of {commands} command(s) of the log, records {records}, refusals {refusals}; {UNKNOWN}")
    };
    for (open, on_chain, others, end) in [
        // Two commands of the log, one record and one refusal: of which is not written.
        (
            vec![None, None],
            (&[1][..], &[2][..]),
            (0, 0),
            cannot(2, "1", "2"),
        ),
        (
            vec![Some(1), Some(2)],
            (&[1, 2], &[3]),
            (0, 0),
            cannot(2, "1 2", "3"),
        ),
        // The refusal, or the record, is one the log knows to be of another command.
        (vec![None], (&[1], &[2]), (0, 1), cannot(2, "1", "2")),
        (vec![None], (&[1], &[]), (1, 0), cannot(2, "1", "none")),
        // One command of the log, and more on the chain than it can have made.
        (vec![None], (&[1, 2], &[]), (0, 0), cannot(1, "1 2", "none")),
        (
            vec![Some(1)],
            (&[1], &[2, 3]),
            (0, 0),
            cannot(1, "1", "2 3"),
        ),
        (vec![None], (&[], &[2, 3]), (0, 0), cannot(1, "none", "2 3")),
        // A refusal is behind the record of what it refuses.
        (vec![None], (&[3], &[2]), (0, 0), cannot(1, "3", "2")),
        // The log says that the record is another one.
        (vec![Some(7)], (&[3], &[]), (0, 0), cannot(1, "3", "none")),
    ] {
        let line = said(&open, on_chain, others, 8);
        assert!(line.ends_with(&end), "{line}\n{end}");
    }
}

// Derivation: a command between two cutoffs is a record of the log of its own, so a log that ends in
// the second it was entered in may lack another like it, which the refusal could then be of. The
// replay says so. With the next cutoff in the log there can be none, as a command is dated by the
// cutoff before it.
// REQ: OA-REG-116
#[test]
fn a_log_that_ends_in_the_second_of_a_command_may_lack_another_like_it_and_the_replay_says_so() {
    let more =
        "; the log ends in the second it was entered in, so an entry like it may have come after";
    for (ends_s, said_so) in [(4, true), (5, true), (6, false)] {
        for on_chain in [(&[2][..], &[3][..]), (&[2], &[]), (&[], &[3])] {
            let line = said(&[None], on_chain, (0, 0), ends_s);
            assert_eq!(line.ends_with(more), said_so, "{ends_s}: {line}");
        }
        // The log has its record: that one is not of another.
        assert!(!said(&[Some(2)], (&[2], &[]), (0, 0), ends_s).ends_with(more));
    }
}

// Derivation: why the outcome is not known, by how the session closed and what the chain lost; a
// command the chain takes no record of, and a chain that cannot be read, are said as such.
// REQ: OA-REG-116
#[test]
fn the_replay_says_why_an_outcome_is_not_known() {
    let why = |stopped: Option<&StopNote>, close, gap| {
        let text = unknown(stopped, close, gap);
        let rest = text.strip_prefix("whether it took effect is not known: ");
        rest.unwrap().to_owned()
    };
    let lost = Close::InOrder { lost: true };
    let killed = "no manifest of the session's close is beside it";
    assert_eq!(why(None, Close::NotStated, false), killed);
    let note = StopNote::default();
    assert_eq!(
        why(Some(&note), Close::Unfinished, false),
        "the log had stopped, the session's close did not finish"
    );
    for (close, gap) in [(lost, false), (Close::InOrder { lost: false }, true)] {
        assert_eq!(why(None, close, gap), "entries were lost from the chain");
    }
    let kept = Close::InOrder { lost: false };
    assert_eq!(why(None, kept, false), "the log does not say");

    let mut one = waiting(Some(2));
    one.key = None;
    let open = Open {
        waiting: vec![one],
        queued: Vec::new(),
    };
    let line = |chain| lines(&open, &chain, None, Close::NotStated, None).remove(0);
    let nothing = Chain {
        found: vec![Found::default()],
        behind: Behind::default(),
    };
    assert!(line(Ok(nothing)).contains("\t2\tC\t1\tthe entry chain takes no record of it; "));
    assert!(line(Err("no chain".into())).contains("\tno chain; whether it took effect"));
}

// Derivation: a command is found by all four of its position, action, target and time.
// REQ: OA-REG-116
#[test]
fn a_record_is_of_a_command_with_the_same_position_action_target_and_time() {
    let command = event(b"A", 5);
    let key = Key::of(&command);
    let mut other_words = command;
    other_words.details[0] = b'Y';
    assert!(key.is_of(&command) && key.is_of(&other_words));
    let mut position = command;
    position.principal = 2;
    let mut action = command;
    action.action = Action::AlertAcknowledge;
    for other in [position, action, event(b"AB", 5), event(b"A", 6)] {
        assert!(!key.is_of(&other));
    }
}

// Derivation: a log is behind its session by twelve cutoffs at the most when it has not stopped (ten
// wait, one is being synced, one is being made). The commands of twelve cutoffs past its end say
// nothing whatever the time between them, those of thirteen say that it stopped. Two commands of one
// cutoff, a command dated no later than the log's end, and what the engine records by itself count
// for none.
// REQ: OA-REG-078
#[test]
fn a_log_is_said_to_have_stopped_by_the_cutoffs_the_chain_goes_on_for_and_not_by_the_time() {
    let ends = 100 * S;
    let ends_ns = i64::try_from(ends).unwrap();
    for apart in [S, 60 * S] {
        let mut behind = Behind::default();
        behind.take(&event(b"A", ends), true, Some(ends_ns));
        for n in 1..=12 {
            for _ in 0..2 {
                behind.take(&event(b"A", ends + n * apart), true, Some(ends_ns));
            }
        }
        for n in 13..100 {
            behind.take(&event(b"A", ends + n * apart), false, Some(ends_ns));
        }
        assert_eq!(behind.stop(ends_ns), None, "{apart}");
        behind.take(&event(b"A", ends + 100 * apart), true, Some(ends_ns));
        let note = behind.stop(ends_ns).unwrap();
        assert!(
            note.reason.ends_with("with commands of 13 cutoffs"),
            "{}",
            note.reason
        );
        assert_eq!(behind.count, 1 + 24 + 87 + 1);
    }
}

// Derivation: the replay could not have a weather file, so its two picture digests (`p`, `q`) are not
// the evidence's (`a`, `b`). The first line differs in them alone and matches. The second is the
// evidence's last and is cut off: in the second digest, or in the state after it. It is where the
// evidence ends, and is not when what is left of its state differs.
// REQ: OA-REG-115
#[test]
fn the_evidence_of_a_stopped_log_may_end_in_a_line_whose_picture_is_not_compared() {
    use crate::input_log_file::EvidenceCompare;
    let first = "0\tframe\t1\ta\tb\tstate\talerts\tentry\n";
    for (cut, ends) in [
        ("1\tframe\t2\ta\tb", true),
        ("1\tframe\t2\ta\tb\tsta", true),
        ("1\tframe\t2\ta\tb\tsxa", false),
    ] {
        let live = format!("{first}{cut}");
        let mut compare = EvidenceCompare::of_a_stopped_log(live.as_bytes());
        compare.push_without_pictures("0\tframe\t1\tp\tq\tstate\talerts\tentry");
        compare.push_without_pictures("1\tframe\t2\tp\tq\tstate\talerts\tentry");
        assert_eq!(compare.finish_after(false).is_ok(), ends, "{cut}");
    }
}
