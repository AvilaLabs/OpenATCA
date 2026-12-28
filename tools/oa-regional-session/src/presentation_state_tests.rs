//! The presentation read back from its bytes does what the written one does (OA-REG-154). The
//! history is that of the alert control tests: six aircraft in three standing conflicts, on a
//! session that keeps an entry chain.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::alert_control::{AlertControlCommand, AlertControlRequest};
use crate::runtime::transaction_tests::alert_control_tests::{
    chained, emergency_sounds_of, step_emergency, Fixture,
};
use crate::runtime::{
    regional_accept_report, regional_ca_control, regional_console_overlay, regional_display_report,
};
use crate::runtime::{OwnershipFlight, RegionalRuntime};

/// The aircraft of the two emergencies that stand when the state is written.
const ACKNOWLEDGED: u32 = 0x00ac_0000;
const SOUNDING: u32 = 0x00ac_0002;
/// The last cutoff before the state is written.
pub(in crate::runtime) const WRITTEN_AT: i64 = 8;
const S: i64 = 1_000_000_000;
const LATE: &str = "COMMAND 9 RECORDING LATE, OVER 10 S, NOT ACCEPTED";

/// One command on the session's entry chain, taken at `second`.
pub(in crate::runtime) fn enter(f: &mut Fixture, second: i64, request: AlertControlRequest) {
    let command = AlertControlCommand {
        principal: 51,
        time_ns: u64::try_from(second * S).unwrap(),
        reason: "SECTOR COORDINATION".to_owned(),
        role: None,
        request,
    };
    regional_ca_control(&mut f.runtime, &command).expect("command is accepted");
}

pub(in crate::runtime) fn follow(runtime: &mut RegionalRuntime, ident: [u8; 8]) {
    runtime.ownership_flight = Some(OwnershipFlight {
        gufi: 7,
        ident,
        gone_in_frame: None,
    });
}

/// A display's report of the frame just sent, and what the engine makes of taking it.
pub(in crate::runtime) fn report(runtime: &mut RegionalRuntime) -> Vec<u8> {
    let (bytes, _) = regional_display_report(runtime, 1, 5_000_000).expect("a report");
    bytes.to_vec()
}

/// The session up to the state, and the report of its last frame, not yet given to the engine:
/// two emergencies, one of them acknowledged, a display that reported and whose report of the last
/// frame is due, an entry of the console waiting for the next frame and a flight followed.
pub(in crate::runtime) fn history() -> (Fixture, Vec<u8>) {
    let mut f = chained();
    let squawks = [(0, 0o7700), (2, 0o7600)];
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &squawks, &[]);
    }
    enter(
        &mut f,
        5,
        AlertControlRequest::EmergencyAcknowledge {
            addr: ACKNOWLEDGED,
            code: 0o7700,
        },
    );
    for second in 6..WRITTEN_AT {
        step_emergency(&mut f.runtime, second, &squawks, &[]);
        let bytes = report(&mut f.runtime);
        regional_accept_report(&mut f.runtime, &bytes).expect("taken");
    }
    follow(&mut f.runtime, *b"ABC101\0\0");
    f.runtime.bind_display_seq(8, 76);
    f.runtime
        .note_console_entry(8, dif::ENTRY_ACCEPTED, "ACCEPTED");
    step_emergency(&mut f.runtime, WRITTEN_AT, &squawks, &[]);
    let due = report(&mut f.runtime);
    f.runtime.bind_display_seq(9, 77);
    f.runtime
        .note_console_entry(9, dif::ENTRY_RECORDING_LATE, LATE);
    (f, due)
}

fn written(runtime: &RegionalRuntime) -> Vec<u8> {
    let mut enc = Enc::new();
    presentation_state_encode(runtime, &mut enc).expect("within its bounds");
    enc.bytes
}

fn read(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    presentation_state_decode(runtime, &mut dec)?;
    dec.finish()
}

#[track_caller]
pub(in crate::runtime) fn same_frame(a: &RegionalRuntime, b: &RegionalRuntime) {
    assert_eq!(a.presentation_bytes(), b.presentation_bytes());
    assert_eq!(a.presentation_digest(), b.presentation_digest());
}

// Derivation: what is written, read into a session that has seen no frame and written again, is the
// same bytes: a part that is not restored is a new presentation's and writes other bytes.
// REQ: OA-REG-154
#[test]
fn a_state_written_read_and_written_again_is_the_same_bytes() {
    let (mut a, _) = history();
    a.runtime.surveillance.frame_unshown = true;
    // What the history leaves as a new presentation has it, so that dropping it would show.
    let p = a
        .runtime
        .presentation
        .as_deref_mut()
        .expect("a presentation");
    p.last_entry = Some((4, dif::ENTRY_ACCEPTED));
    a.runtime.carry_answers(vec![crate::switch_answers::Answer {
        seq: 12,
        state: dif::ENTRY_ACCEPTED,
        text: "ACCEPTED".to_owned(),
        waits: Some((3, "HOLD ABC101".to_owned())),
    }]);
    let p = a
        .runtime
        .presentation
        .as_deref_mut()
        .expect("a presentation");
    p.clipped_texts = 3;
    p.published_sua = 5;
    let p = a.runtime.presentation.as_deref().expect("a presentation");
    assert_eq!((p.starts.old.len(), p.aural.sounding()), (2, 4));
    assert_eq!(p.console_entries.len(), 1);
    assert!(p.published_ownership.is_some());
    assert_eq!(p.monitor.missed(), 1);
    let frame = a.runtime.presentation_frame().unwrap();
    let rows = frame.alerts.iter();
    assert_eq!(
        rows.filter(|x| x.net == dif::NET_EMERGENCY_CODE)
            .map(|x| (x.key_a, x.ack))
            .collect::<Vec<_>>(),
        [
            (ACKNOWLEDGED, dif::ACK_ACKNOWLEDGED),
            (SOUNDING, dif::ACK_UNACKNOWLEDGED)
        ]
    );
    let bytes = written(&a.runtime);
    let mut fresh = chained();
    read(&mut fresh.runtime, &bytes).expect("read");
    assert_eq!(written(&fresh.runtime), bytes);
    same_frame(&a.runtime, &fresh.runtime);
    assert_eq!(
        a.runtime.presentation_frame(),
        fresh.runtime.presentation_frame()
    );
    assert!(fresh.runtime.surveillance.frame_unshown);
    // A session with no frame yet says so, and reading that leaves none.
    let none = written(&chained().runtime);
    assert_eq!(none, [0, 0]);
    read(&mut fresh.runtime, &none).expect("read");
    assert!(fresh.runtime.presentation_frame().is_none());
}

// Derivation: two sessions have the same history; one then has its presentation replaced by the
// one read from the other's bytes. Everything they are given after is the same, so every frame,
// report and verdict is. Emergencies begin, stand and end, a conflict is suppressed and comes
// back, a report made before the state is taken after it, an entry is answered after it under the
// display's number given before it, and a display stops reporting and resumes.
// REQ: OA-REG-154
#[test]
fn the_presentation_read_back_makes_the_same_frames_as_the_one_written() {
    let (mut a, due) = history();
    let (mut b, due_b) = history();
    assert_eq!(due, due_b);
    read(&mut b.runtime, &written(&a.runtime)).expect("read");
    same_frame(&a.runtime, &b.runtime);
    let taken = regional_accept_report(&mut a.runtime, &due);
    assert!(taken.is_ok());
    assert_eq!(regional_accept_report(&mut b.runtime, &due), taken);
    for f in [&mut a, &mut b] {
        f.runtime
            .note_console_entry(9, dif::ENTRY_ACCEPTED, "ACCEPTED");
    }
    let mut raised = false;
    for second in WRITTEN_AT + 1..=WRITTEN_AT + 30 {
        let first = if second < 20 { 0o7700 } else { 0o1200 };
        let third = if (15..25).contains(&second) {
            0o7700
        } else {
            0o1200
        };
        let squawks = [(0, first), (2, 0o7600), (4, third)];
        for f in [&mut a, &mut b] {
            if second == 12 {
                enter(
                    f,
                    second - 1,
                    AlertControlRequest::PairSuppress {
                        addr_a: SOUNDING,
                        addr_b: SOUNDING + 1,
                        duration_ns: 5 * S,
                    },
                );
            }
            step_emergency(&mut f.runtime, second, &squawks, &[]);
        }
        same_frame(&a.runtime, &b.runtime);
        if second == WRITTEN_AT + 1 {
            let entries = &a.runtime.presentation_frame().unwrap().entries;
            let numbers: Vec<u64> = entries.iter().map(|e| e.entry_seq).collect();
            assert_eq!(numbers, [76, 77, 77]);
        }
        if second == WRITTEN_AT + 2 {
            let entries = &a.runtime.presentation_frame().unwrap().entries;
            let said: Vec<_> = entries.iter().map(|e| (e.entry_seq, e.state)).collect();
            assert_eq!(said, [76, 77].map(|number| (number, dif::ENTRY_ACCEPTED)));
        }
        let made = report(&mut a.runtime);
        assert_eq!(report(&mut b.runtime), made);
        if !(22..28).contains(&second) {
            assert_eq!(
                regional_accept_report(&mut a.runtime, &made),
                regional_accept_report(&mut b.runtime, &made)
            );
        }
        raised |= a.runtime.display_report_statuses_stand().0;
        if second % 4 == 0 {
            for f in [&mut a, &mut b] {
                follow(&mut f.runtime, *b"DEF202\0\0");
                regional_console_overlay(&mut f.runtime, "REDRAW").expect("redraw");
            }
            same_frame(&a.runtime, &b.runtime);
        }
    }
    assert!(raised, "the silent display was named");
    assert_eq!(
        a.runtime.display_report_counts(),
        b.runtime.display_report_counts()
    );
    assert_eq!(written(&a.runtime), written(&b.runtime));
}

// Derivation: at the first cutoff after the state the three conflicts and the two emergencies stand
// as they did: each has the start it had, and no sound starts. With no `StartBook` the emergency
// alerts would begin at this cutoff; with no `AuralBook` every sound would start again.
// REQ: OA-REG-154
#[test]
fn a_standing_alert_neither_begins_nor_sounds_again_after_the_state() {
    let (a, _) = history();
    let (mut b, _) = history();
    let starts = |runtime: &RegionalRuntime| -> Vec<(u8, u32, i64)> {
        let frame = runtime.presentation_frame().unwrap();
        let rows = frame.alerts.iter();
        rows.map(|x| (x.net, x.key_a, x.start_ns)).collect()
    };
    let before = starts(&a.runtime);
    assert_eq!(before.len(), 5);
    read(&mut b.runtime, &written(&a.runtime)).expect("read");
    step_emergency(
        &mut b.runtime,
        WRITTEN_AT + 1,
        &[(0, 0o7700), (2, 0o7600)],
        &[],
    );
    assert_eq!(starts(&b.runtime), before);
    let frame = b.runtime.presentation_frame().unwrap();
    assert_eq!(frame.aural.len(), 4);
    assert!(frame.aural.iter().all(|e| e.phase == dif::AURAL_CONTINUING));
    assert_eq!(
        emergency_sounds_of(&b.runtime),
        [(dif::AURAL_EMERGENCY_CODE, dif::AURAL_CONTINUING, 0)]
    );
}

// Derivation: a copy of the runtime has everything but the presentation, and its surveillance holds
// no `published` table. With the presentation read back, a redraw as its first record publishes
// the frame the original publishes: from the frame read back, and needing nothing of `published`.
// REQ: OA-REG-154
#[test]
fn a_redraw_as_the_first_record_after_the_state_publishes_the_same_frame() {
    let (mut a, _) = history();
    let mut b = a.runtime.checkpoint_clone().expect("copy");
    assert!(b.presentation_frame().is_none());
    read(&mut b, &written(&a.runtime)).expect("read");
    let before = a.runtime.presentation_digest();
    for runtime in [&mut a.runtime, &mut b] {
        follow(runtime, *b"DEF202\0\0");
        regional_console_overlay(runtime, "REDRAW").expect("redraw");
    }
    assert_ne!(a.runtime.presentation_digest(), before);
    same_frame(&a.runtime, &b);
}

// Derivation: every form of the ownership line has its own tags, so each is read back as itself.
// REQ: OA-REG-154
#[test]
fn every_form_of_the_ownership_line_is_read_back() {
    let (callsign, unit) = (*b"ABC101\0\0", *b"SECTOR2\0");
    let owners = [
        OwnerField::Stated(unit),
        OwnerField::Doubtful(None),
        OwnerField::Doubtful(Some(unit)),
        OwnerField::Unstated,
    ];
    let handoffs = [
        HandoffField::Phase(OwnershipPhase::Current),
        HandoffField::Phase(OwnershipPhase::Offered { to: unit }),
        HandoffField::Phase(OwnershipPhase::Accepted { by: unit }),
        HandoffField::Phase(OwnershipPhase::StaleOffer { to: unit }),
        HandoffField::Doubtful,
    ];
    let mut lines = vec![None, Some(OwnershipLine::NotInView { callsign })];
    for owner in owners {
        lines.extend(handoffs.map(|handoff| {
            Some(OwnershipLine::Flight {
                callsign,
                owner,
                handoff,
            })
        }));
    }
    for line in lines {
        let mut enc = Enc::new();
        ownership_encode(line, &mut enc);
        let mut dec = Dec::new(&enc.bytes);
        assert_eq!(ownership_decode(&mut dec), Ok(line));
        assert_eq!(dec.finish(), Ok(()));
    }
}

/// A presentation grown past the first room of the frame, the alert starts and the sounds, as a
/// busy session's is.
pub(in crate::runtime) fn grow(runtime: &mut RegionalRuntime) {
    let p = runtime.presentation.as_deref_mut().expect("a presentation");
    let room = p.bytes.capacity();
    let alert = p.frame.alerts[0];
    while p.bytes.len() <= room {
        let more = room / 64;
        p.frame.alerts.extend(std::iter::repeat_n(alert, more));
        p.digest = dif::encode(&p.frame, &mut p.bytes).expect("a frame");
    }
    p.starts.old = (0..2_000).map(|a| (1, a, 0, 0, S)).collect();
    let alerts: Vec<dif::AlertRecord> = (0..900)
        .map(|key_a| dif::AlertRecord {
            net: dif::NET_CONFLICT_ALERT,
            key_a,
            ..dif::AlertRecord::default()
        })
        .collect();
    p.aural.update((S, 0), &alerts, &[], &mut p.frame.aural);
}

// Derivation: the frame, the alert starts and the sounds are each grown past the room a new
// presentation reserves. A new session of the same profile reads all of it and writes the same
// bytes; a reader that held them to the reserved room would refuse.
// REQ: OA-REG-154
#[test]
fn what_has_grown_past_its_first_room_is_read_back() {
    let (mut a, _) = history();
    grow(&mut a.runtime);
    let bytes = written(&a.runtime);
    let mut fresh = chained();
    read(&mut fresh.runtime, &bytes).expect("read");
    assert_eq!(written(&fresh.runtime), bytes);
    same_frame(&a.runtime, &fresh.runtime);
}

// Derivation: one over a bound, the writer names what is over and appends nothing.
// REQ: OA-REG-154
#[test]
fn the_writer_refuses_what_no_reader_would_take() {
    let (mut a, _) = history();
    let refused = |runtime: &RegionalRuntime| {
        let mut enc = Enc::new();
        let said = presentation_state_encode(runtime, &mut enc);
        assert!(enc.bytes.is_empty());
        said
    };
    let p = a.runtime.presentation.as_deref_mut().expect("one");
    p.starts.old = vec![(1, 0, 0, 0, S); ALERTS_MOST + 1];
    assert_eq!(refused(&a.runtime), Err("alert starts"));
    let p = a.runtime.presentation.as_deref_mut().expect("one");
    p.bytes.resize(dif::MAX_FRAME_BYTES + 1, 0);
    assert_eq!(refused(&a.runtime), Err("frame"));
}

/// The number written at `at`.
fn count_at(bytes: &[u8], at: usize) -> usize {
    usize::try_from(u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())).unwrap()
}

// Derivation: each row spoils one field of a good state, at the place the layout gives it, and the
// reader names that field. The session keeps the presentation it had.
// REQ: OA-REG-154
#[test]
fn a_state_that_does_not_fit_is_refused_by_the_name_of_the_field() {
    let (a, _) = history();
    let good = written(&a.runtime);
    let starts = 10 + count_at(&good, 2);
    let aural = starts + 8 + 21 * count_at(&good, starts);
    let parted = aural + 8 + 40 * count_at(&good, aural);
    // After the parted sounds: the last frame's time, the step of its number and what is said again.
    let entries = parted + 8 + 40 * count_at(&good, parted) + (9 + 8 + 17) + 10;
    let text_len = entries + 8 + 13;
    let said = text_len + 1 + usize::from(good[text_len]);
    assert_eq!(count_at(&good, said), 1, "a result of a frame before");
    // The answers of an engine before: none, so two counts, a place and no time.
    let carried = said + 8 + 8 + 13 + 1 + "ACCEPTED".len();
    let seq_at = carried + 8 + 8 + 8 + 9 + 256 * 16;
    let ownership = seq_at + 16;
    assert_eq!(good[ownership], 2, "a flight not in view");
    let next = ownership + 9 + 8 + 16 * 74;
    let number = |at: usize, value: u64| {
        let mut bad = good.clone();
        bad[at..at + 8].copy_from_slice(&value.to_le_bytes());
        bad
    };
    let byte = |at: usize, value: u8| {
        let mut bad = good.clone();
        bad[at] = value;
        bad
    };
    let swapped = |at: usize, len: usize| {
        let mut bad = good.clone();
        bad[at..at + 2 * len].rotate_left(len);
        bad
    };
    let bad_value = CodecError::BadValue;
    let cases = [
        (number(2, u64::MAX), bad_value("frame")),
        (byte(10, b'?'), bad_value("frame")),
        (number(starts, 780_336), bad_value("starts.len")),
        (swapped(starts + 8, 21), bad_value("starts.order")),
        (number(aural, 780_336), bad_value("aural.len")),
        (swapped(aural + 8, 40), bad_value("aural.order")),
        (number(parted, 780_336), bad_value("aural.len")),
        (number(entries, 65), bad_value("console_entries.len")),
        (byte(text_len + 1, 1), bad_value("console_entries.text")),
        (number(said, 65), bad_value("said.len")),
        (number(carried, 257), bad_value("carried")),
        (number(carried + 8, 257), bad_value("carried")),
        (number(seq_at, 256), bad_value("display_seq_at")),
        (
            byte(ownership, 9),
            CodecError::UnknownTag("published_ownership", 9),
        ),
        (number(next, 16), bad_value("monitor.next")),
        (good[..good.len() - 1].to_vec(), CodecError::Truncated),
    ];
    let (mut b, _) = history();
    let held = written(&b.runtime);
    for (bytes, refused) in cases {
        let mut dec = Dec::new(&bytes);
        assert_eq!(
            presentation_state_decode(&mut b.runtime, &mut dec),
            Err(refused)
        );
        assert_eq!(written(&b.runtime), held);
    }
}
