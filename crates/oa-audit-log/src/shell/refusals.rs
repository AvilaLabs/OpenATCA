//! The commands whose record is on a controller-entry chain and that were then refused by a
//! refusal record behind it (OA-REG-116).
//!
//! With entries deferred, a controller entry's record means "requested by this position at this
//! time"; whether it took effect is the input log's to say. An entry refused after its record
//! landed is followed on the chain by a second record with the same position, target and time and
//! a result of refused. This lists each such pair: a list for the reader, not an error and not a
//! gap, and the verdict on the chain does not change for it. An entry whose session ended before
//! it took effect has no second record, so the chain cannot show it; the replay of the input log
//! lists those.

use oa_audit_core::{Action, Event, Record};
use std::collections::VecDeque;

/// The accepted records kept to match a refusal against. The outbox holds at most 256 records
/// and the entry table 64 entries, so a refusal follows its record within a few hundred; a
/// restart refuses what the old session left, and that is the same few. Four times the outbox
/// leaves room for the records of other commands between them, and each key is a few hundred bytes.
pub const WINDOW: usize = 1024;
/// The longest command text a line carries.
const COMMAND_MAX: usize = 120;
/// The first word of a line of the list.
pub const LINE_MARK: &str = "requested_then_refused";

/// One record that was refused behind itself.
// A7.2: cold struct, size guard waived; at most one per record of a chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The sequence of the record of the request.
    pub sequence: u64,
    /// The sequence of the refusal record behind it.
    pub refusal: u64,
    /// The command: the form of the record and the operation it names.
    pub command: String,
    /// The position that entered it.
    pub position: u64,
    /// Why, as the refusal record gives it.
    pub reason: String,
}

impl Refused {
    /// The line the verifier prints: the mark, the record, the command, the position and why,
    /// separated by tabs.
    pub fn line(&self) -> String {
        format!(
            "{LINE_MARK}\t{}\t{}\t{}\t{}\trefused by its refusal record {}",
            self.sequence, self.command, self.position, self.reason, self.refusal
        )
    }
}

/// What identifies a request: who, about what, when.
#[derive(Clone, PartialEq, Eq)]
struct Key {
    principal: u64,
    time_ns: u64,
    target: Vec<u8>,
}

struct Waiting {
    key: Key,
    sequence: u64,
    command: String,
}

/// Matches refusal records to the records they refuse, as a chain's records are read in order.
// A7.2: cold struct, size guard waived; one per verification.
#[derive(Default)]
pub struct Matcher {
    waiting: VecDeque<Waiting>,
    found: Vec<Refused>,
}

impl Matcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next record of the chain.
    pub fn push(&mut self, record: &Record) {
        let event = &record.event;
        if event.action != Action::ControllerEntry {
            return;
        }
        let details = details_of(event);
        let key = key_of(event);
        match outcome_in(&details) {
            Some(Outcome::Accepted) => {
                if self.waiting.len() >= WINDOW {
                    self.waiting.pop_front();
                }
                self.waiting.push_back(Waiting {
                    key,
                    sequence: record.sequence,
                    command: command_of(&details),
                });
            }
            Some(Outcome::Refused(reason)) => {
                let at = self.waiting.iter().position(|waiting| waiting.key == key);
                // A refusal with no request behind it is an entry refused before it was recorded,
                // which is the ordinary refusal and is not listed.
                if let Some(waiting) = at.and_then(|at| self.waiting.remove(at)) {
                    self.found.push(Refused {
                        sequence: waiting.sequence,
                        refusal: record.sequence,
                        command: waiting.command,
                        position: event.principal,
                        reason,
                    });
                }
            }
            None => {}
        }
    }

    /// The requests refused after their record, in the order of their records.
    pub fn refused(&self) -> &[Refused] {
        &self.found
    }
}

/// What a record says of the command it is of.
// A7.2: cold enum, size guard waived; one per record read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It was asked for: the record of the request.
    Accepted,
    /// It was refused, for this reason.
    Refused(String),
}

/// What the record of `event` says of its command; `None` for a record that is of no command (an
/// end or an expiry the engine records by itself, a gap marker) or that has no result.
pub fn outcome_of(event: &Event) -> Option<Outcome> {
    outcome_in(&details_of(event))
}

fn details_of(event: &Event) -> String {
    let bytes = event
        .details
        .get(..usize::from(event.details_len))
        .unwrap_or(&[]);
    String::from_utf8_lossy(bytes).into_owned()
}

fn key_of(event: &Event) -> Key {
    Key {
        principal: event.principal,
        time_ns: event.time_ns,
        target: event
            .target
            .get(..usize::from(event.target_len))
            .unwrap_or(&[])
            .to_vec(),
    }
}

/// The result a record's details give: the family form has a `result` line of `accepted` or
/// `refused` and then a `refusal` line; the flight-data form has a `result` line of `ACCEPTED`,
/// `UNDONE` (an entry that undoes the one before it) or `REFUSED: reason`.
fn outcome_in(details: &str) -> Option<Outcome> {
    let mut lines = details.lines();
    while let Some(line) = lines.next() {
        let Some(value) = line.strip_prefix("result\t") else {
            continue;
        };
        if matches!(value, "accepted" | "ACCEPTED" | "UNDONE") {
            return Some(Outcome::Accepted);
        }
        if let Some(reason) = value.strip_prefix("REFUSED: ") {
            return Some(Outcome::Refused(reason.to_owned()));
        }
        if value == "refused" {
            let reason = lines
                .find_map(|next| next.strip_prefix("refusal\t"))
                .unwrap_or("no reason given");
            return Some(Outcome::Refused(reason.to_owned()));
        }
        return None;
    }
    None
}

/// The form of a record (its first line) and the operation it names, in one line of text.
fn command_of(details: &str) -> String {
    let mut lines = details.lines();
    let form = lines.next().unwrap_or("");
    let operation = details
        .lines()
        .find_map(|line| {
            ["op\t", "request\t", "intent\t"]
                .iter()
                .find_map(|key| line.strip_prefix(key))
        })
        .unwrap_or("");
    format!("{form} {operation}")
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(COMMAND_MAX)
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use oa_audit_core::{Role, DETAILS_CAPACITY, TARGET_CAPACITY};

    fn record(sequence: u64, principal: u64, target: &str, time_ns: u64, details: &str) -> Record {
        let mut event = Event {
            principal,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target: [0; TARGET_CAPACITY],
            target_len: target.len() as u8,
            time_ns,
            details: [0; DETAILS_CAPACITY],
            details_len: details.len() as u16,
        };
        event.target[..target.len()].copy_from_slice(target.as_bytes());
        event.details[..details.len()].copy_from_slice(details.as_bytes());
        Record {
            sequence,
            event,
            previous: [0; 32],
            digest: [0; 32],
        }
    }

    const ACCEPTED: &str = "TRK-V1\nunit\t3\nop\tINITIATE\naddress\tA1B2C3\nresult\taccepted\n";
    const REFUSED: &str =
        "TRK-V1\nunit\t3\nop\tINITIATE\naddress\tA1B2C3\nresult\trefused\nrefusal\tA LATER ENTRY TOOK EFFECT FIRST\n";

    #[test]
    fn a_refusal_behind_its_record_is_listed_with_the_record_the_command_the_position_and_why() {
        let mut matcher = Matcher::new();
        matcher.push(&record(1, 3, "A1B2C3", 500, ACCEPTED));
        matcher.push(&record(2, 3, "A1B2C3", 500, REFUSED));
        assert_eq!(
            matcher.refused(),
            [Refused {
                sequence: 1,
                refusal: 2,
                command: "TRK-V1 INITIATE".into(),
                position: 3,
                reason: "A LATER ENTRY TOOK EFFECT FIRST".into(),
            }]
        );
        assert_eq!(
            matcher.refused()[0].line(),
            "requested_then_refused\t1\tTRK-V1 INITIATE\t3\tA LATER ENTRY TOOK EFFECT FIRST\trefused by its refusal record 2"
        );
    }

    #[test]
    fn a_flight_data_entry_refused_behind_its_record_is_listed() {
        let mut matcher = Matcher::new();
        let accepted =
            "CONTROLLER-ENTRY-V1\nunit\t2\nintent\tHANDOFF\nresult\tACCEPTED\nwall_ms\t1\n";
        let refused = "CONTROLLER-ENTRY-V1\nunit\t2\nintent\tHANDOFF\nresult\tREFUSED: ENTRY NOT QUEUED\nwall_ms\t1\n";
        matcher.push(&record(7, 2, "AC1", 90, accepted));
        matcher.push(&record(9, 2, "AC1", 90, refused));
        let [one] = matcher.refused() else {
            unreachable!("one listed");
        };
        assert_eq!((one.sequence, one.refusal), (7, 9));
        assert_eq!(one.reason, "ENTRY NOT QUEUED");
    }

    // Derivation: an undo is a command as the entry it undoes is, with a word of its own for its
    // result, and it can be refused after its record like any other. An end the engine records by
    // itself is of no command.
    // REQ: OA-REG-116
    #[test]
    fn an_undo_refused_behind_its_record_is_listed_and_an_expiry_is_no_command() {
        let details =
            |result: &str| format!("CONTROLLER-ENTRY-V1\nintent\tUndoLast\nresult\t{result}\n");
        let mut matcher = Matcher::new();
        matcher.push(&record(3, 2, "AC1", 90, &details("UNDONE")));
        matcher.push(&record(4, 2, "AC1", 90, &details("REFUSED: LATE")));
        let [one] = matcher.refused() else {
            unreachable!("one listed");
        };
        assert_eq!((one.sequence, one.refusal), (3, 4));
        for word in ["EXPIRED", "ENDED: PLAN CHANGED", "expired"] {
            let ended = record(5, 2, "AC1", 90, &details(word));
            assert_eq!(outcome_of(&ended.event), None, "{word}");
        }
    }

    #[test]
    fn a_refusal_with_no_record_before_it_and_a_record_never_refused_are_not_listed() {
        let mut matcher = Matcher::new();
        matcher.push(&record(1, 3, "A1B2C3", 500, REFUSED));
        matcher.push(&record(2, 3, "FFFFFF", 600, ACCEPTED));
        assert!(matcher.refused().is_empty());
    }

    #[test]
    fn a_refusal_for_another_position_or_time_is_not_matched_to_a_record() {
        let mut matcher = Matcher::new();
        matcher.push(&record(1, 3, "A1B2C3", 500, ACCEPTED));
        matcher.push(&record(2, 4, "A1B2C3", 500, REFUSED));
        matcher.push(&record(3, 3, "A1B2C3", 501, REFUSED));
        assert!(matcher.refused().is_empty());
    }

    #[test]
    fn a_record_older_than_the_window_is_not_matched() {
        let mut matcher = Matcher::new();
        matcher.push(&record(1, 3, "A1B2C3", 500, ACCEPTED));
        for n in 0..WINDOW as u64 {
            matcher.push(&record(2 + n, 9, "OTHER", 1_000 + n, ACCEPTED));
        }
        matcher.push(&record(5000, 3, "A1B2C3", 500, REFUSED));
        assert!(matcher.refused().is_empty());
    }

    // Derivation: read from a real file through the verifier's own reader, the list is the same
    // and the checkpoint that comes back is the one a plain verification gives.
    // REQ: OA-REG-116
    #[test]
    fn a_chain_read_from_a_file_gives_the_list_and_the_same_verdict() {
        let path = std::env::temp_dir().join(format!("oa-refusals-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut at = oa_audit_core::genesis();
        for record in [
            record(1, 3, "A1B2C3", 500, ACCEPTED),
            record(2, 4, "FFFFFF", 510, ACCEPTED),
            record(3, 3, "A1B2C3", 500, REFUSED),
        ] {
            at = crate::shell::append(&path, at, record.event).unwrap();
        }
        let mut matcher = Matcher::new();
        let read = crate::shell::read_records(&path, at, &mut |record| matcher.push(&record));
        assert_eq!(read.unwrap(), crate::shell::verify(&path, at).unwrap());
        let [one] = matcher.refused() else {
            unreachable!("one listed");
        };
        assert_eq!((one.sequence, one.refusal, one.position), (1, 3, 3));
        let _ = std::fs::remove_file(&path);
    }
}
