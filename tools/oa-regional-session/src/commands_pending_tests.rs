//! The records of an entry that waits for its record: how they are written to the log and read
//! back (OA-REG-116).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{decode_input, encode_input, LogInput};

// REQ: OA-REG-116
#[test]
fn the_deferral_a_commit_and_a_refusal_are_records_of_their_own_and_read_back() {
    let (tag, body) = encode_input(&LogInput::DeferEntries).unwrap();
    assert_eq!((tag, body.len()), (45, 0));
    assert_eq!(decode_input(tag, &body).unwrap(), LogInput::DeferEntries);

    for (records, lost) in [(0u32, 0u64), (3, 0b101), (u32::MAX, u64::MAX)] {
        let flush = LogInput::ChainFlush { records, lost };
        let (tag, body) = encode_input(&flush).unwrap();
        assert_eq!((tag, body.len()), (46, 12));
        assert_eq!(body[..4], records.to_le_bytes());
        assert_eq!(body[4..], lost.to_le_bytes());
        assert_eq!(decode_input(tag, &body).unwrap(), flush);
        // A byte more or less is refused.
        assert!(decode_input(tag, &body[..11]).is_err());
        let mut long = body;
        long.push(0);
        assert!(decode_input(tag, &long).is_err());
    }
    for ticket in [1, 2, u64::MAX] {
        let apply = LogInput::EntryApply { ticket };
        let (tag, body) = encode_input(&apply).unwrap();
        assert_eq!((tag, body.len()), (48, 8));
        assert_eq!(body, ticket.to_le_bytes());
        assert_eq!(decode_input(tag, &body).unwrap(), apply);
        assert!(decode_input(tag, &body[..7]).is_err());
    }

    let refuse = LogInput::EntryRefuse {
        ticket: 3,
        reason: "the entry was not recorded in time; REPORT TO TECHNICIAN".into(),
    };
    let (tag, body) = encode_input(&refuse).unwrap();
    assert_eq!(tag, 47);
    assert_eq!(body[..8], 3u64.to_le_bytes());
    assert_eq!(decode_input(tag, &body).unwrap(), refuse);
    assert!(decode_input(tag, &body[..4]).is_err());
    // A reason past the limit is not written, and one read past it is refused.
    let long = LogInput::EntryRefuse {
        ticket: 1,
        reason: "x".repeat(257),
    };
    assert!(encode_input(&long).is_err());
    let mut too_long = 1u64.to_le_bytes().to_vec();
    too_long.extend(std::iter::repeat_n(b'x', 257));
    assert!(decode_input(47, &too_long).is_err());
    // A reason that is not text is refused.
    let mut bad = 1u64.to_le_bytes().to_vec();
    bad.push(0xff);
    assert!(decode_input(47, &bad).is_err());
}

// Derivation: the kinds 55 and 56 are the next free ones; a queued entry has the body of the entry
// record of kind 18, and the rule is one byte, 1. A rule this program does not know, or a byte more
// or less, is refused: the log was written by another program.
// REQ: OA-REG-077, OA-REG-116
#[test]
fn the_entry_rule_and_a_queued_record_are_records_of_their_own_and_read_back() {
    use crate::input_log_audit::AuditInput;
    use crate::input_log_more::{EntryLog, EntryLogResult};
    let rule = LogInput::Audit(AuditInput::EntryRule);
    assert_eq!(encode_input(&rule).unwrap(), (56, vec![1]));
    assert_eq!(decode_input(56, &[1]).unwrap(), rule);
    for bad in [&[][..], &[0], &[2], &[1, 0]] {
        assert!(decode_input(56, bad).is_err(), "{bad:?}");
    }
    let entry = EntryLog {
        actor_unit: 2,
        identity: oa_display::interaction::FlightIdentity {
            gufi: [7; 16],
            aircraft_address: 0xAB_C101,
            centre: *b"ZAU\0",
            plan_id: *b"PLAN00000001",
        },
        intent: oa_display::interaction::Intent::TakeHandoff(2),
        prior: None,
        new_value: None,
        result: EntryLogResult::Expired,
        time_ns: 21,
        wall_ms: 22,
        monotonic_ns: 23,
    };
    let (_, body) = encode_input(&LogInput::RecordEntry(entry.clone())).unwrap();
    let queued = LogInput::Audit(AuditInput::QueueEntry(entry));
    assert_eq!(encode_input(&queued).unwrap(), (55, body.clone()));
    assert_eq!(decode_input(55, &body).unwrap(), queued);
    assert!(decode_input(55, &body[..body.len() - 1]).is_err());
}
