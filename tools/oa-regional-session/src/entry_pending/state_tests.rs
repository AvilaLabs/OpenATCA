//! The table of waiting entries as bytes (OA-REG-152): every part filled, and every bound.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::sectors::{SectorCommand, SectorRequest};
use crate::signin::{SignInCommand, SignInRequest};

fn record(details: usize) -> Queued {
    let (target, target_len) = oa_audit_core::target(b"SIGNIN unit=1 sign-out").unwrap();
    let (details, details_len) = oa_audit_core::details(&vec![b'x'; details]).unwrap();
    let event = oa_audit_core::Event {
        principal: 1,
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns: 5,
        details,
        details_len,
    };
    Queued::from_event(&event, Some(7), Some((1, 2, *b"SECTOR1\0", *b"SECTOR2\0"))).unwrap()
}

fn sign_out() -> HeldCommand {
    HeldCommand::SignIn(SignInCommand {
        principal: 1,
        time_ns: 9,
        request: SignInRequest::SignOut,
    })
}

fn held(ticket: u64, command: HeldCommand, plan: Option<Queued>) -> PendingEntry {
    PendingEntry {
        ticket,
        state: EntryState::Recorded { sequence: 4 },
        record_abs: 2,
        body: Body::Held(Box::new(Held { command, plan })),
    }
}

fn receipt(word: &'static str) -> SignInReceipt {
    SignInReceipt {
        audit_sequence: 3,
        outgoing: Some(*b"ALPHA\0\0\0"),
        incoming: None,
        saved: Some(Default::default()),
        not_applied: vec![word],
        brightness_pct: Some(50),
    }
}

/// A table with every part that is written filled.
fn original() -> PendingEntries {
    let mut pending = PendingEntries::new();
    let sector = HeldCommand::Sector(SectorCommand {
        principal: 2,
        time_ns: 11,
        request: SectorRequest::Undo { version: 3 },
    });
    pending.rows.push(held(1, sign_out(), Some(record(3_000))));
    pending.rows.push(held(2, sector, None));
    pending.next_ticket = 5;
    pending.outbox.push(record(10));
    pending.flushed = 6;
    pending.ends_recorded.push((8, 9, [1; 8], [2; 8]));
    pending.count_loss(12);
    pending.notices.push(Notice {
        ticket: 3,
        text: "SIGNOUT TAKEN".to_owned(),
        end: true,
    });
    pending.ends_lost = 1;
    pending.note_unrecorded();
    pending.set_rule(EntryRule::Before);
    pending.note_display(4, "REFUSED".to_owned());
    pending.note_done(4, receipt(NOT_APPLIED));
    // One refused with its record on the chain, one whose record is still queued.
    let refused = held(9, sign_out(), None);
    pending.unapplied.note_refused(&refused, "a later entry");
    let mut queued = held(10, sign_out(), Some(record(10)));
    queued.state = EntryState::Admitted;
    pending.unapplied.note_refused(&queued, "a later entry");
    pending
}

fn written(pending: &PendingEntries) -> Vec<u8> {
    let mut enc = Enc::new();
    pending_encode(pending, &mut enc).unwrap();
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<PendingEntries, CodecError> {
    let mut pending = PendingEntries::new();
    let mut dec = Dec::new(bytes);
    pending_decode(&mut pending, &mut dec)?;
    dec.finish()?;
    Ok(pending)
}

// REQ: OA-REG-152
#[test]
fn every_part_of_the_table_is_read_back() {
    let pending = original();
    let mut back = read(&written(&pending)).unwrap();
    assert_eq!(written(&back), written(&pending));
    assert_eq!(back, pending);
    assert!(back.outbox_capacity() >= MAX_OUTBOX);
    // The parts a table's equality leaves out.
    assert_eq!(back.unapplied(), pending.unapplied());
    assert_eq!(back.take_display(), vec![(4, "REFUSED".to_owned())]);
    assert_eq!(back.take_done(), vec![(4, Box::new(receipt(NOT_APPLIED)))]);
    let mut pending = pending;
    back.unapplied_flushed(10, Some(20));
    pending.unapplied_flushed(10, Some(20));
    assert_eq!(back.unapplied(), pending.unapplied());
}

// REQ: OA-REG-152
#[test]
fn a_table_that_breaks_a_bound_is_refused_by_field() {
    let refused = |change: fn(&mut PendingEntries)| {
        let mut pending = original();
        change(&mut pending);
        read(&written(&pending)).unwrap_err()
    };
    let field = CodecError::BadValue;
    // One entry twice would be answered twice.
    assert_eq!(
        refused(|p| p.rows.push(p.rows[1].clone())),
        field("pending_entries.rows")
    );
    assert_eq!(
        refused(|p| p.next_ticket = 2),
        field("pending_entries.rows")
    );
    assert_eq!(
        refused(|p| p.outbox.resize(MAX_OUTBOX + 1, record(1))),
        field("pending_entries.outbox")
    );
    assert_eq!(
        refused(|p| p.outbox.resize(MAX_LONG_BOXES + 1, record(3_000))),
        field("pending_entries.outbox")
    );
    let bytes = written(&original());
    assert_eq!(read(&bytes[..bytes.len() - 1]), Err(CodecError::Truncated));
}

// REQ: OA-REG-152
#[test]
fn what_the_table_holds_and_the_writer_cannot_carry_is_refused_by_name() {
    let mut other_word = original();
    other_word.note_done(5, receipt("RANGE"));
    let mut enc = Enc::new();
    assert_eq!(
        pending_encode(&other_word, &mut enc),
        Err("waiting entries")
    );
}
