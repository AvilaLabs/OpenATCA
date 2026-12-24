//! Commands of the families that wait for their record (OA-REG-116). Shell.
//!
//! A command that hides or changes something (a suppression, an inhibit, an acknowledgment, and
//! in later families a hold, a sector, a track control) is not applied until its record is on the
//! chain. It is applied in two passes, and both run the family's own code:
//!
//! 1. At its logged input the command is checked and applied to a trial copy of the family's
//!    table; the record the family would write is queued instead of appended ([`Append::Queued`]),
//!    and the command waits for the record with a ticket. The real table is not changed.
//! 2. At the logged input after its record is on the chain, the same code runs again with the
//!    sequence the chain gave ([`Append::Recorded`]), against the table as it is by then, and
//!    builds the record again. If it builds a different record from the one admitted, the table
//!    changed while the command waited and the command is refused, with its refusal queued behind
//!    the record (which says "result accepted" and stays as it was written).
//!
//! Pass 1 works on a copy, so a second command on the same table would be checked against a table
//! the first has not changed. A second command is therefore held as it was entered, unchecked and
//! with no record queued, behind the first, and is checked and queued inside the logged input
//! that applies or refuses the one before it, so a replay does the same. Its time limit counts
//! from its own admission.
//!
//! A command that takes effect at once refuses every command entered before it on its subject
//! that is still held, planned or not, in its own logged input ([`LATER_ENTRY_FIRST`]): one held
//! behind it was checked against a table it has since changed, and taking effect after it could
//! undo it. One that is refused cancels the held commands of the same position on its subject, and
//! no other position's, in its own logged input ([`LATER_ENTRY_CANCELLED`]): it did not change the
//! table, but it said the opposite of what the position still holds.
//!
//! The rule for the chain: every record that says "result accepted" and whose command did not take
//! effect is followed by a refusal record of that command. A record that lands after its command
//! was refused (the time ran out, the session restarted, a later command took effect first or was
//! refused, the table changed) stays on the chain as it was written and the refusal is written
//! behind it.
//!
//! A command that brings a warning back never waits and is never refused because of the disk: it
//! takes effect at its own logged input and its record goes to the outbox with no ticket. If that
//! record is lost, the gap marker counts it, the strip counts it, and the controller is told the
//! warning is back on and was not recorded.
//!
//! A record that is lost is counted here and nowhere else in a family ([`Sink::append`],
//! [`Sink::put`]): what a family returns of it is for the console row, and is never the count.

use crate::alert_control::AlertControlAudit;
use crate::entry_pending::{PendingEntries, Queued};
use oa_audit_core::Event;

/// The end of the strip's line of entry records that are not on the chain: the message number and
/// the next step of the status follow it.
pub(crate) const ENTRY_NOT_AUDITED_END: &str = " - REPORT TO TECHNICIAN";

/// What an append came to.
// A7.2: cold enum, size guard waived; one per record.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Append {
    /// The record is on the chain at this sequence.
    Recorded { sequence: u64 },
    /// The record is queued for the chain: it has no sequence yet.
    Queued,
    /// The record was not written or queued; the reason.
    Failed(Reason),
}

/// Why an append failed: text that reads as it is, so a failure says what the chain said.
#[derive(PartialEq, Eq)]
pub(crate) struct Reason(pub(crate) String);

impl std::fmt::Debug for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for Reason {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl From<&str> for Reason {
    fn from(text: &str) -> Self {
        Self(text.to_owned())
    }
}

/// Which record an append is, so a sink can say what a failure means for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    /// The record of the command itself.
    Command,
    /// The record of a command's refusal.
    Refusal,
    /// The record of the end of a control, found by the sweep.
    End,
}

/// How a family's append is made, and so what the family does when it is queued.
// A7.2: cold enum, size guard waived; one per command.
#[derive(Debug)]
pub(crate) enum Mode {
    /// Append now, as a session without deferral does.
    Direct,
    /// Pass 1: queue the command's record under `ticket`; the command does not take effect.
    /// `late` is for a command that was held unchecked behind another: its time was checked
    /// against the session clock when it was admitted, and the clock has moved on since.
    Hold { ticket: u64, late: bool },
    /// A command that brings a warning back: it takes effect now, its record is queued with no
    /// ticket, and `notice` is what the controller is told if the record is lost.
    Taken { notice: String },
    /// An end record found by the sweep: queued, counted on the strip if lost.
    End,
    /// Pass 2: the record `row` is on the chain at `sequence`; the command takes effect if the
    /// record it builds now is that row.
    Second { row: Box<Queued>, sequence: u64 },
}

/// The place a family's records go, and the mode they go in.
pub(crate) struct Sink<'a> {
    pending: Option<&'a mut PendingEntries>,
    mode: Mode,
    queued: Option<Queued>,
    /// The records a sink with no outbox could not append (see [`Sink::lost`]).
    lost: u64,
}

impl<'a> Sink<'a> {
    pub(crate) fn direct() -> Sink<'static> {
        Sink {
            pending: None,
            mode: Mode::Direct,
            queued: None,
            lost: 0,
        }
    }

    pub(crate) fn new(pending: &'a mut PendingEntries, mode: Mode) -> Self {
        Self {
            pending: Some(pending),
            mode,
            queued: None,
            lost: 0,
        }
    }

    /// Whether the command takes effect at this pass: false for pass 1, which only queues.
    pub(crate) fn takes_effect(&self) -> bool {
        !matches!(self.mode, Mode::Hold { .. })
    }

    /// Whether this is pass 2.
    pub(crate) fn is_second(&self) -> bool {
        matches!(self.mode, Mode::Second { .. })
    }

    /// The details of the record admitted for the command, in pass 2.
    pub(crate) fn admitted(&self) -> Option<&str> {
        match &self.mode {
            Mode::Second { row, .. } => Some(row.details_text()),
            _ => None,
        }
    }

    /// Whether the command's time was checked against the session clock before this pass, and
    /// the clock has moved on since: pass 2, and pass 1 of a command that was held unchecked.
    pub(crate) fn skips_clock(&self) -> bool {
        matches!(
            self.mode,
            Mode::Second { .. } | Mode::Hold { late: true, .. }
        )
    }

    /// Whether the command takes effect whatever the disk does.
    pub(crate) fn never_refused(&self) -> bool {
        matches!(self.mode, Mode::Taken { .. })
    }

    /// The row pass 1 queued for the command, taken once.
    pub(crate) fn take_queued(&mut self) -> Option<Queued> {
        self.queued.take()
    }

    /// The records the chain itself did not take, for a session that does not defer: the caller
    /// adds them to its count. With an outbox they are counted in its table, and this is 0.
    pub(crate) fn lost(&self) -> u64 {
        self.lost
    }

    /// Counts one record that was not made or not taken, for the strip (OA-AUDIT-018).
    pub(crate) fn count_lost(&mut self) {
        match self.pending.as_deref_mut() {
            Some(pending) => pending.note_unrecorded(),
            None => self.lost = self.lost.saturating_add(1),
        }
    }

    /// Appends a record no one waits for (`None` when it could not be made): it is on the chain,
    /// queued, or counted. There is nothing for the caller to do about it, so nothing is returned.
    pub(crate) fn put(
        &mut self,
        audit: &mut AlertControlAudit,
        event: Option<Event>,
        record: Record,
    ) {
        let Some(event) = event else {
            return self.count_lost();
        };
        // One that fails is counted by the append.
        let _ = self.append(audit, event, record);
    }

    /// Makes the append of `event`. On a chain not deferred it is appended and the chain position
    /// of `audit` moves; with the chain deferred it is queued, or compared with the record
    /// admitted. A record that fails is counted here, once, whatever the family makes of it: all
    /// but an alert end, which its caller keeps and tries again, and a second pass whose record is
    /// on the chain already.
    pub(crate) fn append(
        &mut self,
        audit: &mut AlertControlAudit,
        event: Event,
        record: Record,
    ) -> Append {
        let kept = record == Record::End || (record == Record::Command && self.is_second());
        let appended = self.append_uncounted(audit, event, record);
        if !kept && matches!(appended, Append::Failed(_)) {
            self.count_lost();
        }
        appended
    }

    fn append_uncounted(
        &mut self,
        audit: &mut AlertControlAudit,
        event: Event,
        record: Record,
    ) -> Append {
        let Some(pending) = self.pending.as_deref_mut() else {
            return match crate::entry_audit::append_receipt(
                &audit.audit_log,
                audit.checkpoint,
                event,
            ) {
                Ok((checkpoint, receipt)) => {
                    audit.checkpoint = checkpoint;
                    Append::Recorded {
                        sequence: receipt.sequence(),
                    }
                }
                Err(error) => Append::Failed(format!("{error:?}").into()),
            };
        };
        let fact = |pending: &mut PendingEntries, row: Queued, notice: Option<(&str, bool)>| {
            if pending.queue_fact(row, notice) {
                Append::Queued
            } else {
                Append::Failed(crate::entry_pending::OUTBOX_FULL.into())
            }
        };
        let built = |ticket: Option<u64>| {
            Queued::from_event(&event, ticket, None).map_err(|error| format!("{error:?}"))
        };
        match (&self.mode, record) {
            (_, Record::Refusal) => match built(None) {
                Ok(row) => fact(pending, row, None),
                Err(error) => Append::Failed(error.into()),
            },
            (Mode::Direct, _) => Append::Failed("no outbox for a direct append".into()),
            (Mode::Hold { ticket, .. }, Record::Command) => match built(Some(*ticket)) {
                Ok(row) => match pending.queue_entry(row.clone()) {
                    Ok(_) => {
                        self.queued = Some(row);
                        Append::Queued
                    }
                    Err(reason) => Append::Failed(reason.into()),
                },
                Err(error) => Append::Failed(error.into()),
            },
            (Mode::Taken { notice }, Record::Command) => match built(None) {
                Ok(row) => fact(pending, row, Some((notice.as_str(), false))),
                // The command takes effect and is not retried, so a record that cannot be built
                // is a loss like one the outbox cannot hold: counted for the gap marker.
                Err(error) => {
                    pending.count_loss(event.time_ns);
                    Append::Failed(error.into())
                }
            },
            // An end record is kept by its caller and tried again at the next frame: with no room
            // nothing is queued and nothing is counted, so a wait is not a loss.
            (Mode::End, Record::End) if !pending.has_end_room() => {
                Append::Failed(crate::entry_pending::OUTBOX_FULL.into())
            }
            (Mode::End, Record::End) => match built(None) {
                Ok(row) => fact(pending, row, Some(("", true))),
                Err(error) => Append::Failed(error.into()),
            },
            (Mode::Second { row, sequence }, Record::Command) => match built(row.ticket) {
                Ok(again) if again == **row => Append::Recorded {
                    sequence: *sequence,
                },
                Ok(_) => Append::Failed(CHANGED_WHILE_RECORDING.into()),
                Err(error) => Append::Failed(error.into()),
            },
            (_, _) => Append::Failed("record not allowed in this mode".into()),
        }
    }
}

/// What a family's run came to in a pass, for the families after alert control.
// A7.2: cold enum, size guard waived; one per command.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pass<R> {
    /// The command took effect.
    Done(R),
    /// The command was checked and its record queued; it takes effect when the record is on the
    /// chain.
    Queued,
}

/// Where a command's own record went, as a family reads it to decide what to do next.
// A7.2: cold enum, size guard waived; one per command.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Landing {
    /// The record is on the chain at this sequence: the command takes effect.
    Recorded(u64),
    /// Pass 1: the record is queued and the command waits; nothing takes effect.
    Waiting,
    /// The command takes effect now and its record is queued (the sequence is not yet known).
    Queued,
    /// The command takes effect now and its record could not be queued: counted lost.
    Lost,
    /// Pass 2 found the table changed, or the record could not be built again: the command is
    /// refused and the refusal queued behind the record that is on the chain.
    Refused { reason: String, audited: bool },
    /// The append failed and the command does not take effect.
    Failed(Reason),
}

impl Sink<'_> {
    /// Appends the record of a command that was accepted by the family's check, and says what the
    /// family does next. `refusal` builds the refusal record the family writes when pass 2 finds
    /// the command can no longer take effect (given the reason).
    pub(crate) fn land(
        &mut self,
        audit: &mut AlertControlAudit,
        event: Event,
        refusal: impl FnOnce(&str) -> Option<Event>,
    ) -> Landing {
        match self.append(audit, event, Record::Command) {
            Append::Recorded { sequence } => Landing::Recorded(sequence),
            Append::Queued if !self.takes_effect() => Landing::Waiting,
            Append::Queued => Landing::Queued,
            // A command that brings a warning back is never refused for the disk.
            Append::Failed(_) if self.never_refused() => Landing::Lost,
            // The record on the chain says accepted and the command did not take effect: its
            // refusal is queued behind it.
            Append::Failed(reason) if self.is_second() => {
                let reason = reason.0;
                let audited = match refusal(&reason) {
                    Some(event) => matches!(
                        self.append(audit, event, Record::Refusal),
                        Append::Recorded { .. } | Append::Queued
                    ),
                    None => {
                        self.count_lost();
                        false
                    }
                };
                Landing::Refused { reason, audited }
            }
            Append::Failed(error) => Landing::Failed(error),
        }
    }
}

/// Why a command whose record is on the chain is refused: the table was changed in the meantime so
/// that the command no longer does what the record says.
pub(crate) const CHANGED_WHILE_RECORDING: &str =
    "the table changed while the command was recording; enter it again";

/// Why a held command is refused when a command of the same position on its subject, entered after
/// it to reverse it, was itself refused: the controller has said the opposite of what is held, and
/// the later entry did not take effect to show it.
pub(crate) const LATER_ENTRY_CANCELLED: &str =
    "a later entry cancelled it; enter it again if still wanted";

/// What a family says when the direct sink, which has nothing to queue, reports a command as
/// queued: an internal fault.
pub(crate) const DIRECT_QUEUED: &str = "a direct command was queued; REPORT TO TECHNICIAN";

/// Why a held command is refused when a command on its subject took effect at once after it was
/// entered: it was checked against a table that command has since changed.
pub(crate) const LATER_ENTRY_FIRST: &str = "a later entry took effect first; enter it again";

/// What the controller is told of a command that took effect and whose record was lost.
pub(crate) const NOT_RECORDED_TAKEN: &str = "NOT RECORDED; REPORT TO TECHNICIAN";

/// Queues `event`, a family's refusal record, and gives the text the console row shows.
pub(crate) fn queue_refusal_event(
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    event: Option<Event>,
    reason: &str,
) -> String {
    Sink::new(pending, Mode::End).put(audit, event, Record::Refusal);
    format!("REFUSED: {}", reason.to_ascii_uppercase())
}

/// The refusal record of a held command, as its family writes it, from the command alone. Its
/// position, action, target and time are those of the record of the command itself. `of` is the line
/// that names the aircraft of a command on a marked emergency, and empty for any other.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    command: &crate::entry_pending::HeldCommand,
    of: &str,
    reason: &str,
) -> Option<Event> {
    use crate::entry_pending::HeldCommand;
    match command {
        HeldCommand::Alert(command) => {
            crate::alert_control::refusal_event(audit, command, of, reason)
        }
        HeldCommand::Hold(command) => crate::holds::refusal_event(audit, command, reason),
        HeldCommand::Sector(command) => crate::sectors::refusal_event(audit, command, reason),
        HeldCommand::Track(command) => crate::track_control::refusal_event(audit, command, reason),
        HeldCommand::View(command) => crate::liveview::refusal_event(audit, command, reason),
        HeldCommand::SignIn(command) => crate::signin::refusal_event(audit, command, reason),
        HeldCommand::Sua(command) => crate::sua::refusal_event(audit, command, reason),
        HeldCommand::Neighbour(command) => {
            crate::interfacility::neighbour_entry::refusal_event(audit, command, reason)
        }
    }
}

/// Queues the refusal of a held command, by its family, and gives the text the row shows. The
/// command was never applied, so nothing else changes; a record of it that is on the chain or
/// lands later stays there as requested, with this refusal after it. `marks` are the marked
/// emergencies, to name the aircraft of a command on one that has no record yet.
pub(crate) fn refuse_held(
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    held: &crate::entry_pending::Held,
    marks: Option<&crate::emergency_marks::EmergencyTable>,
    reason: &str,
) -> String {
    // The aircraft of a command on a marked emergency: the one its own record names, or its mark now.
    let of = match &held.command {
        crate::entry_pending::HeldCommand::Alert(command) => {
            let admitted = held.plan.as_ref().map(Queued::details_text);
            let none = crate::emergency_marks::EmergencyTable::default();
            marks
                .unwrap_or(&none)
                .refusal_words(&command.request, admitted)
        }
        _ => String::new(),
    };
    let event = refusal_event(audit, &held.command, &of, reason);
    queue_refusal_event(audit, pending, event, reason)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use oa_audit_core::{Action, Role};

    fn event(details: &[u8]) -> Event {
        let (target, target_len) = oa_audit_core::target(b"CA-AREA vertices=3").unwrap();
        let (details, details_len) = oa_audit_core::details(details).unwrap();
        Event {
            principal: 51,
            role: Role::Operate,
            action: Action::AlertAcknowledge,
            target,
            target_len,
            time_ns: 5_000_000_000,
            details,
            details_len,
        }
    }

    fn audit() -> AlertControlAudit {
        AlertControlAudit {
            audit_log: std::path::PathBuf::from("/nonexistent/never-opened.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(
                b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n",
            )
            .unwrap(),
        }
    }

    // Derivation: the second pass takes effect only if it builds the record that was admitted: the
    // same event gives the sequence the chain gave it, any other (the table changed while the
    // command waited) is refused and the row of the admitted record is not touched.
    // REQ: OA-REG-116
    #[test]
    fn the_second_pass_takes_effect_only_for_the_record_that_was_admitted() {
        let mut pending = PendingEntries::new();
        let admitted = Queued::from_event(&event(b"id\t1"), Some(7), None).unwrap();
        let mut audit = audit();
        let mut same = Sink::new(
            &mut pending,
            Mode::Second {
                row: Box::new(admitted.clone()),
                sequence: 3,
            },
        );
        assert_eq!(
            same.append(&mut audit, event(b"id\t1"), Record::Command),
            Append::Recorded { sequence: 3 }
        );
        let mut other = Sink::new(
            &mut pending,
            Mode::Second {
                row: Box::new(admitted),
                sequence: 3,
            },
        );
        assert_eq!(
            other.append(&mut audit, event(b"id\t2"), Record::Command),
            Append::Failed(CHANGED_WHILE_RECORDING.into())
        );
        assert_eq!(
            pending.outbox_len(),
            0,
            "a second pass queues nothing for itself"
        );
    }

    // Derivation: pass 1 queues the record and says so, and the row carries the ticket; a refusal
    // and an end record are queued with no ticket; a full outbox is a failure for the command's
    // own record and a counted loss for the others.
    // REQ: OA-REG-116
    #[test]
    fn the_first_pass_queues_the_record_under_its_ticket_and_a_refusal_with_none() {
        let mut pending = PendingEntries::new();
        let mut audit = audit();
        let mut hold = Sink::new(
            &mut pending,
            Mode::Hold {
                ticket: 4,
                late: false,
            },
        );
        assert!(!hold.takes_effect());
        assert_eq!(
            hold.append(&mut audit, event(b"id\t1"), Record::Command),
            Append::Queued
        );
        let row = hold.take_queued().expect("the queued row");
        assert_eq!(row.ticket, Some(4));
        assert_eq!(
            hold.append(&mut audit, event(b"refused"), Record::Refusal),
            Append::Queued
        );
        assert_eq!(pending.outbox_len(), 2);
        assert_eq!(pending.rows_from(1).next().unwrap().1.ticket, None);
    }

    // Derivation: a command that takes effect at once and whose row cannot be built (its record
    // does not fit a row) is not recorded, and the loss is counted for the gap marker like any
    // other record the outbox cannot take.
    // REQ: OA-REG-116
    #[test]
    fn a_taken_command_whose_row_cannot_be_built_is_counted_lost() {
        let mut pending = PendingEntries::new();
        let mut audit = audit();
        // An event whose length is past what the chain takes cannot be a row.
        let mut bad = event(b"x");
        bad.details_len = u16::MAX;
        let mut sink = Sink::new(
            &mut pending,
            Mode::Taken {
                notice: "NOT RECORDED".into(),
            },
        );
        assert!(matches!(
            sink.append(&mut audit, bad, Record::Command),
            Append::Failed(_)
        ));
        assert!(pending.tally().is_some(), "the loss is counted");
    }
}
