//! The bounds of the table of entries that wait for their record and of the outbox behind it
//! (OA-REG-116).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::entry_pending::{
    PendingEntries, PendingEntry, Queued, MAX_OUTBOX, MAX_PENDING_ENTRIES, OUTBOX_FULL,
};
use oa_audit_core::{Action, Event, Role};

fn row(time_ns: u64) -> Queued {
    let (target, target_len) = oa_audit_core::target(b"ENTRY unit=1 addr=ABC101").unwrap();
    let (details, details_len) = oa_audit_core::details(b"CONTROLLER-ENTRY-V1\n").unwrap();
    let event = Event {
        principal: 1,
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    Queued::from_event(&event, None, None).unwrap()
}

// Derivation: MAX_OUTBOX rows fit and the next controller entry is refused at once with the
// queue-full text, queuing nothing and counting nothing as lost: the controller is told.
// REQ: OA-REG-116
#[test]
fn a_full_outbox_refuses_a_controllers_entry_at_once_and_queues_nothing() {
    let mut pending = PendingEntries::new();
    for n in 0..MAX_OUTBOX {
        assert_eq!(pending.queue_entry(row(n as u64)), Ok(n as u64));
    }
    assert_eq!(pending.queue_entry(row(0)), Err(OUTBOX_FULL.to_owned()));
    assert_eq!(pending.outbox_len(), MAX_OUTBOX);
    assert_eq!(pending.tally(), None);
}

// Derivation: a record the engine makes by itself is never refused to anyone: at a full outbox it
// is counted as lost, with the first and last time, and the count is bound to the next row that is
// queued, which marks the gap when it is written. Five records are lost, the counts add.
// REQ: OA-REG-116
#[test]
fn an_engine_record_a_full_outbox_cannot_hold_is_counted_as_lost_and_marked_before_the_next_row() {
    let mut pending = PendingEntries::new();
    for n in 0..MAX_OUTBOX {
        assert!(pending.queue_engine(row(n as u64)).is_some());
    }
    for time in 100..105 {
        assert_eq!(pending.queue_engine(row(time)), None);
    }
    let tally = pending.tally().expect("the losses are counted");
    assert_eq!(
        (tally.lost, tally.first_ns, tally.last_ns, tally.bind_abs),
        (5, 100, 104, MAX_OUTBOX as u64)
    );
    assert_eq!(pending.tally_for(MAX_OUTBOX as u64), Some(tally));
    assert_eq!(pending.tally_for(0), None);
}

// Derivation: the table and the outbox are allocated at the start and never grow, so their memory
// is fixed: MAX_OUTBOX rows and MAX_PENDING_ENTRIES entries and the same number of end keys. The
// whole is well inside the session's 56,000 KiB limit.
// REQ: OA-REG-116
#[test]
fn the_table_and_the_outbox_are_allocated_at_the_start_and_fit_the_memory_limit() {
    let pending = PendingEntries::new();
    let bytes = MAX_OUTBOX * std::mem::size_of::<Queued>()
        + MAX_PENDING_ENTRIES * std::mem::size_of::<PendingEntry>()
        + MAX_OUTBOX * std::mem::size_of::<crate::entry_pending::EndKey>();
    eprintln!(
        "table: {} B per row, {} B per entry, {bytes} B in all",
        std::mem::size_of::<Queued>(),
        std::mem::size_of::<PendingEntry>()
    );
    assert!(bytes < 1 << 20, "{bytes}");
    assert!(pending.is_empty());
}

fn state_of(pending: &PendingEntries) -> [u8; 32] {
    crate::input_log_state::pending_state_digest(pending)
}

// Derivation: the table decides what later inputs do, so every part of it that does is in its
// digest: a queued row, the ticket counter, a loss tally, a row flushed. A copy has the digest of
// the original, and the writer's receipts, which a replay has not, are not in it.
// REQ: OA-REG-116
#[test]
fn every_part_of_the_table_that_decides_what_later_inputs_do_is_in_its_digest() {
    let base = PendingEntries::new();
    let first = state_of(&base);
    assert_eq!(state_of(&base.clone()), first);
    let mut row_queued = base.clone();
    row_queued.queue_entry(row(1)).unwrap();
    assert_ne!(state_of(&row_queued), first, "a queued row");
    let mut other_row = base.clone();
    other_row.queue_entry(row(2)).unwrap();
    assert_ne!(state_of(&other_row), state_of(&row_queued), "a row's time");
    let mut ticket = base.clone();
    ticket.take_ticket();
    assert_ne!(state_of(&ticket), first, "the ticket counter");
    let mut lost = PendingEntries::new();
    for n in 0..MAX_OUTBOX {
        lost.queue_engine(row(n as u64));
    }
    let full = state_of(&lost);
    lost.queue_engine(row(9));
    assert_ne!(state_of(&lost), full, "a loss tally");
    let mut other_role = base.clone();
    let mut event = *row(1).event();
    event.role = Role::Configure;
    event.action = Action::AlertAcknowledge;
    other_role
        .queue_entry(Queued::from_event(&event, None, None).unwrap())
        .unwrap();
    assert_ne!(
        state_of(&other_role),
        state_of(&row_queued),
        "the role and action a record is under"
    );
    let mut notice = row_queued.clone();
    notice.queue_fact(row(3), Some(("TAKEN EFFECT, NOT RECORDED", false)));
    let mut notice_other = row_queued.clone();
    notice_other.queue_fact(row(3), Some(("TAKEN EFFECT, NOT RECORDED.", false)));
    assert_ne!(
        state_of(&notice),
        state_of(&notice_other),
        "a notice's text"
    );
    let mut no_notice = row_queued.clone();
    no_notice.queue_fact(row(3), None);
    assert_ne!(state_of(&notice), state_of(&no_notice), "a notice");
    let mut unrecorded = base.clone();
    unrecorded.note_unrecorded();
    assert_eq!(unrecorded.clone().unrecorded(), 1);
    assert_ne!(state_of(&unrecorded), first, "a record the chain never got");
    let mut ends = base.clone();
    ends.note_end_lost();
    assert_ne!(state_of(&ends), first, "an end record lost at a flush");
    let mut shown = row_queued.clone();
    shown.note_display(1, "REFUSED".into());
    assert_eq!(
        state_of(&shown),
        state_of(&row_queued),
        "what is waiting to be shown is not state"
    );
    let mut told = row_queued.clone();
    told.note_receipts(vec![None]);
    assert_eq!(
        state_of(&told),
        state_of(&row_queued),
        "what the writer has reported is not state until it is flushed"
    );
}

// Derivation: a clone keeps every bound allocated, so a checkpoint of the runtime leaves a table
// that does not grow on the step.
// REQ: OA-REG-116
#[test]
fn a_copy_of_the_table_keeps_its_bounds_allocated() {
    let mut pending = PendingEntries::new();
    pending.queue_entry(row(1)).unwrap();
    let copy = pending.clone();
    assert_eq!(copy, pending);
    assert!(copy.outbox_capacity() >= MAX_OUTBOX);
}

// Derivation: a refusal whose cause is the disk or the chain is one the controller cannot act on,
// and who is only told "refused" will enter again: it sends the controller to the technician. A
// refusal the controller can act on (another entry on the flight is still recording, too many
// entries are recording at once, the session restarted) keeps its own text.
// REQ: OA-REG-116
#[test]
fn a_refusal_with_a_disk_cause_says_report_to_technician_and_one_the_controller_can_act_on_does_not(
) {
    use crate::entry_pending::{EARLIER_RECORDING, NOT_RECORDED, TOO_MANY_RECORDING};
    use crate::input_log::entry_pump::{NOT_RECORDED_IN_TIME, RESTARTED, WRITER_GIVEN_UP};
    for disk in [
        OUTBOX_FULL,
        NOT_RECORDED,
        NOT_RECORDED_IN_TIME,
        WRITER_GIVEN_UP,
    ] {
        assert!(disk.ends_with("REPORT TO TECHNICIAN"), "{disk}");
    }
    for own in [EARLIER_RECORDING, TOO_MANY_RECORDING, RESTARTED] {
        assert!(!own.contains("TECHNICIAN"), "{own}");
    }
}

// Derivation: the first record queued for a command that is not a controller's entry keeps its
// role and its action, so the chain records it under the role the principal holds and the
// action of the family; a row cannot be made under another role by accident.
// REQ: OA-REG-116
#[test]
fn a_row_keeps_the_role_and_action_it_was_made_under() {
    let mut event = *row(1).event();
    event.role = Role::Configure;
    event.action = Action::AlertAcknowledge;
    let queued = Queued::from_event(&event, None, None).unwrap();
    assert_eq!(*queued.event(), event);
    assert_ne!(*row(1).event(), event);
}

fn long_event(len: usize) -> oa_audit_core::Event {
    let text = vec![b'x'; len];
    let (details, details_len) = oa_audit_core::details(&text).unwrap();
    let (target, target_len) = oa_audit_core::target(b"T").unwrap();
    oa_audit_core::Event {
        principal: 1,
        role: oa_audit_core::Role::Operate,
        action: oa_audit_core::Action::ControllerEntry,
        target,
        target_len,
        time_ns: 5,
        details,
        details_len,
    }
}

// Derivation: a record longer than a row's own storage (a sector move naming all 128 sectors is
// about 5,500 bytes, the chain takes 20,480) is held whole in a box and comes back as the event it
// was made from, byte for byte, with the digest of the table reading it as it reads any row. At
// most MAX_LONG_BOXES / 2 such records wait at once (each in the outbox and in its command's plan);
// one more is refused as an outbox with no room is, and rows in their own storage are never
// refused for it.
// REQ: OA-REG-116
#[test]
fn a_record_longer_than_a_row_is_held_whole_and_the_boxes_for_them_are_bounded() {
    use crate::entry_pending::{MAX_LONG_BOXES, ROW_DETAILS_MAX};
    let event = long_event(oa_audit_core::DETAILS_CAPACITY);
    let row = Queued::from_event(&event, None, None).unwrap();
    assert_eq!(*row.event(), event, "whole, to the chain's own limit");
    let inline = Queued::from_event(&long_event(ROW_DETAILS_MAX), None, None).unwrap();
    assert_eq!(*inline.event(), long_event(ROW_DETAILS_MAX));
    let mut pending = PendingEntries::new();
    for _ in 0..MAX_LONG_BOXES / 2 {
        assert!(pending.queue_entry(row.clone()).is_ok());
    }
    assert_eq!(
        pending.queue_entry(row.clone()),
        Err(OUTBOX_FULL.to_owned())
    );
    assert!(
        pending.queue_entry(inline).is_ok(),
        "a row of its own size is never refused for it"
    );
    assert!(
        pending.queue_engine(row).is_none(),
        "counted lost, as with a full outbox"
    );
    assert_eq!(pending.tally().map(|t| t.lost), Some(1));
}
