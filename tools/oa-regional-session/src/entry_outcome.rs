//! The commands whose record is on the chain and that did not take effect (OA-REG-116). Shell.
//!
//! With the entries deferred, the chain's record of an entry means "requested by this position at
//! this time"; the input log says whether it took effect. A command whose record landed and that
//! then did not take effect is not an error and not a gap: its refusal is on the chain behind it.
//! A replay of the log lists each such command, and each one the log ends on with no outcome: the
//! record, the command, the position and why, so nobody has to know to look. What the chain beside
//! a log says of the ones with no outcome is in `stopped_replay`.
//!
//! The list is a view. It is not state and it is in no digest: two tables are equal whatever it
//! holds, as with the display list, and what it says is rebuilt by the replay from the log.

use crate::entry_pending::{Body, EntryState, PendingEntry};
use oa_audit_core::Event;
use oa_audit_log::shell::refusals::{outcome_of, Outcome};
use std::collections::VecDeque;

mod state;
pub(crate) use state::{unapplied_decode, unapplied_encode};

/// The most commands refused after their record that the list keeps, the oldest dropped past it,
/// with the count of those dropped. The entry table holds at most 64 entries at a time; 256 is
/// four tables' worth, more than a controller's shift of refusals at the rate the limit of an
/// entry's wait allows (one a second at the very most), and the list is a few kilobytes.
pub const MAX_LISTED: usize = 256;

/// The most refusals kept waiting for the flush that says where their record landed: the outbox's
/// size, since each waits for a row of it.
const AWAITING_MAX: usize = crate::entry_pending::MAX_OUTBOX;

/// The longest command text a line carries.
const COMMAND_TEXT_MAX: usize = 120;

/// The first word of a line of the list for a command the log says was refused.
pub const LINE_MARK: &str = "recorded_not_applied";

/// The first word of a line for a command whose outcome the log does not hold (see `stopped_replay`).
pub const OUTCOME_MARK: &str = "outcome_not_logged";

/// What the log says of a command whose record is on the chain and that it does not say took effect.
// A7.2: cold enum, size guard waived; one per listed command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// It was refused after its record, and the refusal is on the chain behind the record.
    Refused(String),
    /// The log ends with the command waiting, so it does not say what came of it.
    NoOutcome,
}

impl Why {
    fn text(&self) -> String {
        match self {
            Why::Refused(reason) => format!("refused by its refusal record: {reason}"),
            Why::NoOutcome => "no outcome in the log".to_owned(),
        }
    }
}

/// One command whose record is on the chain and that the log does not say took effect.
// A7.2: cold struct, size guard waived; at most MAX_LISTED and the entries waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unapplied {
    /// The sequence of its record on the entry chain.
    pub sequence: u64,
    /// The command, in a line of text.
    pub command: String,
    /// The position that entered it.
    pub position: u64,
    pub why: Why,
}

impl Unapplied {
    /// The line the verifier and the replay print: the mark, the record, the command, the
    /// position and why, separated by tabs.
    pub fn line(&self) -> String {
        let mark = match self.why {
            Why::Refused(_) => LINE_MARK,
            Why::NoOutcome => OUTCOME_MARK,
        };
        format!(
            "{mark}\t{}\t{}\t{}\t{}",
            self.sequence,
            self.command,
            self.position,
            self.why.text()
        )
    }
}

/// A command refused while its record was queued or being written: its place on the chain is
/// not known until the flush says where the record landed, or that it did not.
#[derive(Clone, Debug)]
struct Awaiting {
    ticket: u64,
    command: String,
    position: u64,
    reason: String,
}

/// The commands refused after their record, newest last. Two lists are equal whatever they hold.
// A7.2: cold struct, size guard waived; one per entry table.
#[derive(Debug, Default)]
pub struct UnappliedList {
    refused: VecDeque<Unapplied>,
    omitted: u64,
    awaiting: Vec<Awaiting>,
}

impl Clone for UnappliedList {
    /// A copy keeps its bounds allocated, as the original has them, so that a refusal on the step
    /// after a checkpoint allocates nothing.
    fn clone(&self) -> Self {
        let mut copy = Self::new();
        copy.refused.extend(self.refused.iter().cloned());
        copy.omitted = self.omitted;
        copy.awaiting.extend(self.awaiting.iter().cloned());
        copy
    }
}

impl PartialEq for UnappliedList {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for UnappliedList {}

impl UnappliedList {
    /// A list with its room allocated now.
    pub(crate) fn new() -> Self {
        Self {
            refused: VecDeque::with_capacity(MAX_LISTED),
            omitted: 0,
            awaiting: Vec::with_capacity(AWAITING_MAX),
        }
    }

    /// Notes `entry`, refused for `reason`. One whose record is on the chain is listed; one whose
    /// record is still queued is listed when its flush says it landed; one that has no record
    /// (a held command never checked) is not.
    pub(crate) fn note_refused(&mut self, entry: &PendingEntry, reason: &str) {
        let (command, position) = text_of(entry);
        match (&entry.state, &entry.body) {
            (EntryState::Recorded { sequence }, _) => self.push(Unapplied {
                sequence: *sequence,
                command,
                position,
                why: Why::Refused(reason.to_owned()),
            }),
            (EntryState::Admitted, Body::Held(held)) if held.plan.is_none() => {}
            (EntryState::Admitted, _) => {
                if self.awaiting.len() >= AWAITING_MAX {
                    self.awaiting.remove(0);
                }
                self.awaiting.push(Awaiting {
                    ticket: entry.ticket,
                    command,
                    position,
                    reason: reason.to_owned(),
                });
            }
        }
    }

    /// The flush wrote the record of `ticket` at `sequence`, or did not write it (`None`).
    pub(crate) fn flushed(&mut self, ticket: u64, sequence: Option<u64>) {
        let Some(at) = self.awaiting.iter().position(|row| row.ticket == ticket) else {
            return;
        };
        let row = self.awaiting.remove(at);
        if let Some(sequence) = sequence {
            self.push(Unapplied {
                sequence,
                command: row.command,
                position: row.position,
                why: Why::Refused(row.reason),
            });
        }
    }

    fn push(&mut self, unapplied: Unapplied) {
        if self.refused.len() >= MAX_LISTED {
            self.refused.pop_front();
            self.omitted = self.omitted.saturating_add(1);
        }
        self.refused.push_back(unapplied);
    }

    /// The commands refused after their record, oldest first, and how many older ones the list
    /// let go.
    pub fn refused(&self) -> (impl Iterator<Item = &Unapplied>, u64) {
        (self.refused.iter(), self.omitted)
    }
}

/// The command and the position of an entry, as one line of text and a number.
fn text_of(entry: &PendingEntry) -> (String, u64) {
    let (command, position) = match &entry.body {
        Body::Held(held) => (format!("{:?}", held.command), held.command.principal()),
        Body::Dispatch(body) => (
            format!("flight entry {:?}", body.effective),
            u64::from(body.request.actor_unit),
        ),
    };
    let command: String = command
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(COMMAND_TEXT_MAX)
        .collect();
    (command, position)
}

/// What the entry chain holds of a command in every record that is of it, whatever else the record
/// says: the position, the action, the target and the time. Two commands may have the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    principal: u64,
    action: oa_audit_core::Action,
    target: Vec<u8>,
    pub time_ns: u64,
}

impl Key {
    pub(crate) fn of(event: &Event) -> Self {
        Self {
            principal: event.principal,
            action: event.action,
            target: target_of(event).to_vec(),
            time_ns: event.time_ns,
        }
    }

    pub(crate) fn is_of(&self, event: &Event) -> bool {
        self.time_ns == event.time_ns
            && self.principal == event.principal
            && self.action == event.action
            && self.target == target_of(event)
    }
}

fn target_of(event: &Event) -> &[u8] {
    event
        .target
        .get(..usize::from(event.target_len))
        .unwrap_or(&[])
}

/// A command that waits for its outcome where the log ends.
// A7.2: cold struct, size guard waived; at most the entries that can wait.
pub(crate) struct Waiting {
    pub command: String,
    pub position: u64,
    /// The sequence of its record, when the log has it on the chain.
    pub sequence: Option<u64>,
    /// Whether it was entered between two cutoffs, by an input of its own, so that the log may end
    /// between it and another of the same second; a flight entry is in the record of its cutoff.
    pub between_cutoffs: bool,
    /// What its records on the chain are found by, made from the command alone, so a command held
    /// unchecked has one too; `None` for a command the chain takes no record of.
    pub key: Option<Key>,
}

/// What a log leaves open where it ends.
// A7.2: cold struct, size guard waived; one per replay.
#[derive(Default)]
pub(crate) struct Open {
    /// The commands that wait, in the order they were entered.
    pub waiting: Vec<Waiting>,
    /// The records and refusals of other commands that are queued for the chain and not on it: they
    /// land behind the log's last record, and are not of a command that waits.
    pub queued: Vec<(Key, Outcome)>,
}

/// What `pending` leaves open.
pub(crate) fn open(
    pending: &crate::entry_pending::PendingEntries,
    audit: &crate::alert_control::AlertControlAudit,
) -> Open {
    let mut rows: Vec<&PendingEntry> = pending.rows.iter().collect();
    rows.sort_by_key(|entry| entry.ticket);
    let waiting = rows
        .iter()
        .map(|entry| {
            let (command, position) = text_of(entry);
            let event = match &entry.body {
                Body::Held(held) => crate::entry_held::refusal_event(audit, &held.command, "", ""),
                Body::Dispatch(body) => crate::commands::refusal_event(audit, body, ""),
            };
            Waiting {
                command,
                position,
                sequence: match entry.state {
                    EntryState::Recorded { sequence } => Some(sequence),
                    EntryState::Admitted => None,
                },
                between_cutoffs: matches!(entry.body, Body::Held(_)),
                key: event.as_ref().map(Key::of),
            }
        })
        .collect();
    let queued = pending
        .rows_from(0)
        .filter(|(_, row)| !rows.iter().any(|entry| row.ticket == Some(entry.ticket)))
        .filter_map(|(_, row)| {
            let event = row.event();
            outcome_of(&event).map(|outcome| (Key::of(&event), outcome))
        })
        .collect();
    Open { waiting, queued }
}

/// `entry` as a listed command with `why`, when its record is on the chain.
pub(crate) fn describe(entry: &PendingEntry, why: Why) -> Option<Unapplied> {
    let EntryState::Recorded { sequence } = entry.state else {
        return None;
    };
    let (command, position) = text_of(entry);
    Some(Unapplied {
        sequence,
        command,
        position,
        why,
    })
}

#[cfg(test)]
#[path = "entry_outcome_tests.rs"]
mod tests;
