//! What is left of a log after a crash, and what a finished log says it made durable (OA-REG-078).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{LogInput, StreamReader};
use crate::input_log_file::{durable_path, evidence_path, open_log, FileLog, DURABLE_MARK};
use crate::input_log_recover::{
    apply_records, carried_encode, recover_log_file, recover_prefix, Carried,
};
use crate::runtime::state::session::Setup;
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::switch_answers::Answers;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-recover-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

/// A finished plain log of `count` steps in `dir`, and the summary of its run.
fn finished(dir: &std::path::Path, count: u32) -> (PathBuf, crate::input_log_file::LogSummary) {
    let mut runtime = runtime();
    let path = dir.join("run.log");
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    for second in 1..=count {
        let input = LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::commands::read_stamp(),
        };
        log.apply(&mut runtime, &input);
    }
    (path, log.finish())
}

fn read(path: &std::path::Path) -> Vec<u8> {
    // seal-allow: test reads back a file it wrote in its temp dir
    std::fs::read(path).unwrap()
}

// Derivation: a log of 5 steps that finished cleanly has 5 whole records and nothing after them,
// so recovery keeps the whole file, cuts 0 bytes, and ends at the chain digest the run reported.
// REQ: OA-REG-078
#[test]
fn a_log_that_finished_recovers_whole() {
    let dir = scratch("clean");
    let (path, summary) = finished(&dir, 5);
    let bytes = read(&path);
    let recovery = recover_prefix(&bytes[..], bytes.len() as u64).unwrap();
    assert_eq!(recovery.records, summary.records);
    assert_eq!(recovery.whole_bytes, bytes.len() as u64);
    assert_eq!(recovery.cut_bytes, 0);
    assert_eq!(recovery.tail, summary.tail);
    assert_eq!(recovery.fault, None);
}

// Derivation: a kill in the middle of writing the last record leaves the file 17 bytes short of
// it. Recovery keeps the records before it (the count of the clean log less one), cuts the 17
// bytes' worth of torn record (its whole length less 17 is what the file still holds of it), names
// the truncation, and ends at the chain digest after the last whole record, which is the digest
// of the clean log's chain one record earlier. The whole bytes are the clean log's
// and recover again with nothing cut; the recovery line states the watermark.
// REQ: OA-REG-078
#[test]
fn a_kill_mid_write_recovers_to_the_last_whole_record_and_states_the_watermark() {
    let dir = scratch("torn");
    let (path, summary) = finished(&dir, 5);
    let clean = read(&path);
    let clean_recovery = recover_prefix(&clean[..], clean.len() as u64).unwrap();
    // The chain digest after the fourth step is the one the fifth record names as its previous.
    let torn_len = clean.len() - 17;
    std::fs::write(&path, &clean[..torn_len]).unwrap();
    let recovery = recover_log_file(&path).unwrap();
    assert_eq!(recovery.records, summary.records - 1);
    assert!(recovery.cut_bytes > 0 && recovery.cut_bytes < clean_recovery.whole_bytes);
    assert_eq!(recovery.whole_bytes + recovery.cut_bytes, torn_len as u64);
    assert!(
        recovery
            .fault
            .as_deref()
            .unwrap_or("")
            .contains("truncated"),
        "{:?}",
        recovery.fault
    );
    let whole = &clean[..recovery.whole_bytes as usize];
    let again = recover_prefix(whole, recovery.whole_bytes).unwrap();
    assert_eq!((again.records, again.cut_bytes), (recovery.records, 0));
    assert_eq!(again.tail, recovery.tail);
    let line = String::from_utf8(read(&dir.join("run.log.recovery"))).unwrap();
    assert_eq!(line, format!("{}\n", recovery.line()));
    assert!(line.starts_with(&format!("recovered\t{}\t", recovery.records)));
    // The torn original is left as the crash left it.
    assert_eq!(read(&path).len(), torn_len);
}

// Derivation: a byte changed in the third record's body breaks that record's digest. Recovery
// keeps the two records before it and names the mismatch; nothing after the break is trusted,
// though the later records are whole.
// REQ: OA-REG-078
#[test]
fn recovery_stops_at_the_first_record_that_does_not_verify() {
    let dir = scratch("altered");
    let (path, _) = finished(&dir, 5);
    let mut bytes = read(&path);
    let clean = recover_prefix(&bytes[..], bytes.len() as u64).unwrap();
    let first = recover_prefix(&bytes[..], 0).unwrap();
    assert_eq!(first.cut_bytes, 0);
    // Reach record 3 through the records before it: it starts after 2 records past the header.
    let mut offset = 40usize;
    for _ in 0..2 {
        let len = u32::from_le_bytes(bytes[offset + 9..offset + 13].try_into().unwrap()) as usize;
        offset += 8 + 1 + 4 + len + 64;
    }
    bytes[offset + 14] ^= 0x55;
    let recovery = recover_prefix(&bytes[..], bytes.len() as u64).unwrap();
    assert_eq!(recovery.records, 2);
    assert_eq!(recovery.whole_bytes, offset as u64);
    assert_eq!(recovery.cut_bytes, bytes.len() as u64 - offset as u64);
    assert!(recovery.fault.unwrap().contains("record 2"));
    assert!(clean.records > 2);
}

// Derivation: a record of kind 200 with the sequence, the link and the hash of the chain is whole: a
// later program wrote it. Cutting it, and every record after it, as a torn end would lose what that
// program ran without a word, so the log is refused, by the record and its kind, and nothing is
// written beside it. The same record short of its last byte is a torn end, and is cut.
// REQ: OA-REG-078
#[test]
fn a_whole_record_of_a_kind_not_known_refuses_the_log_and_is_not_cut() {
    let dir = scratch("later-kind");
    let (path, _) = finished(&dir, 2);
    let mut bytes = read(&path);
    let clean = recover_prefix(&bytes[..], bytes.len() as u64).unwrap();
    let start = bytes.len();
    bytes.extend_from_slice(&clean.records.to_le_bytes());
    bytes.push(200);
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 2, 3]);
    bytes.extend_from_slice(&clean.tail);
    let digest = oa_sha256::sha256(&bytes[start..]);
    bytes.extend_from_slice(&digest);

    let fault = recover_prefix(&bytes[..], bytes.len() as u64).expect_err("refused, not cut");
    assert_eq!(fault.record, clean.records);
    assert!(
        fault.reason.starts_with(crate::input_log::RECORD_NOT_KNOWN)
            && fault.reason.contains("kind 200"),
        "{}",
        fault.reason
    );
    let later = dir.join("later.oalog");
    std::fs::write(&later, &bytes).unwrap();
    std::fs::write(crate::log_lock::lock_path(&later), "").unwrap();
    let mut runtime = runtime();
    let adaptation = regional_adaptation_sha256(&runtime);
    let new = FileLog::create(&dir.join("new.oalog"), adaptation).unwrap();
    let refused = crate::input_log_recover::resume(&later, None, new, &mut runtime)
        .map(|_| ())
        .unwrap_err();
    assert!(refused.contains("kind 200"), "{refused}");
    assert!(!dir.join("later.oalog.recovery").exists());

    let torn = recover_prefix(&bytes[..bytes.len() - 1], bytes.len() as u64 - 1).unwrap();
    assert_eq!(torn.records, clean.records);
    assert_eq!(torn.whole_bytes, start as u64);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a clean stop drains the writer before the run reports done, so the durable file
// beside the evidence holds the line for all 5 cutoffs: 5 records on disk, 5 cutoffs durable of 5 handed over,
// and no wait for room (five cutoffs are far under the ten the channel holds). Whether "log
// behind" was raised depends on the disk, so only its fields' presence is checked here.
// REQ: OA-REG-078
#[test]
fn a_clean_stop_drains_the_writer_and_the_evidence_states_what_is_durable() {
    let dir = scratch("durable");
    let (path, summary) = finished(&dir, 5);
    let drained = summary.durable.clone().expect("a group commit ran");
    assert_eq!((drained.requested_cutoffs, drained.durable_cutoffs), (5, 5));
    assert_eq!(drained.durable_records, summary.records);
    assert_eq!(drained.failure, None);
    let evidence = String::from_utf8(read(&evidence_path(&path))).unwrap();
    assert!(
        evidence.lines().all(|line| !line.starts_with(DURABLE_MARK)),
        "the evidence stays one line to a record"
    );
    let text = String::from_utf8(read(&durable_path(&path))).unwrap();
    let last = text.trim_end();
    let fields: Vec<&str> = last.split('\t').collect();
    assert_eq!(fields[0], DURABLE_MARK);
    assert_eq!(fields[1], summary.records.to_string());
    assert_eq!(&fields[2..4], ["5", "5"]);
    assert_eq!(fields.len(), 8, "{last}");
    assert_eq!(fields[7], "0", "no wait for room");
    assert_eq!(
        summary.line(),
        format!(
            "input log: {} records, 5 fsyncs, 0 failures",
            summary.records
        )
    );
}

// Derivation: a file log whose writer is held on a first sync finds 1, 2, 3, 4 and 5 cutoffs not on
// disk as its five steps are written, so the line is raised at the third (3 behind) and changes at
// the fourth and fifth: three "log behind" records beside the five steps, eight in all. The
// evidence file has one line for each, numbered in the order of the records, and a replay of the
// log gives the text of every line.
// REQ: OA-REG-078
#[test]
fn a_log_behind_record_has_its_own_evidence_line_in_the_order_of_the_records() {
    let dir = scratch("behind-lines");
    let mut runtime = runtime();
    let path = dir.join("run.log");
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    let release = log.hold_writer_for_test();
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    for second in 1..=5 {
        let input = LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::commands::read_stamp(),
        };
        log.apply(&mut runtime, &input);
    }
    release.send(()).unwrap();
    let summary = log.finish();
    assert_eq!(summary.records, 8);
    let evidence = String::from_utf8(read(&evidence_path(&path))).unwrap();
    let lines: Vec<&str> = evidence
        .lines()
        .filter(|line| !line.starts_with(DURABLE_MARK))
        .collect();
    assert_eq!(lines.len(), 8, "{evidence}");
    for (n, line) in lines.iter().enumerate() {
        assert!(line.starts_with(&format!("{n}\t")), "{line}");
    }
    assert!(lines[2].contains("log behind 3 s"), "{}", lines[2]);
    let mut fresh = self::runtime();
    let replayed = crate::input_log::replay_log(&mut fresh, &read(&path)).unwrap();
    for (n, evidence) in replayed.iter().enumerate() {
        assert_eq!(lines[n], format!("{n}\t{}", evidence.line()));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the old engine showed frames 1 to 5 and the disk lost the end of its log with the record
// of the fifth. The engine that takes over holds four and is given the fifth second again, so by its
// count its first frame is number 5, the one a display was shown last and would take for a repeat. By
// the logged step it is past it. The log of that engine, cut and taken again, goes past its frames too,
// and a replay of the last log gives the number the display was given.
// REQ: OA-REG-109
#[test]
fn the_first_frame_after_a_restart_is_new_to_a_display_when_the_log_lost_the_last_one_shown() {
    use oa_display_interface::{silence_take_frame, SilenceWatch};
    let dir = scratch("number");
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    let (mut old, _) = finished(&dir, 5);
    let mut watch = SilenceWatch {
        seen: true,
        sequence: 5,
        ..SilenceWatch::default()
    };
    for restart in 1..=2 {
        // seal-allow: test cuts the end of a file it wrote in its temp dir
        let file = std::fs::OpenOptions::new().write(true).open(&old).unwrap();
        file.set_len(file.metadata().unwrap().len() - 17).unwrap();
        let mut runtime = runtime();
        let model = regional_adaptation_sha256(&runtime);
        let new = dir.join(format!("run-{restart}.log"));
        let fresh = FileLog::create(&new, model).unwrap();
        let (mut log, resumed) =
            crate::input_log_recover::resume(&old, None, fresh, &mut runtime).unwrap();
        assert_eq!(resumed.cutoffs, 4);
        let input = LogInput::Step {
            batch: load.batch(5).unwrap(),
            stamp: crate::commands::read_stamp(),
        };
        log.apply(&mut runtime, &input);
        let shown = watch.sequence;
        let frame = runtime.presentation_frame().unwrap();
        assert!(silence_take_frame(&mut watch, 0, frame), "a repeat");
        assert!(watch.sequence > shown);
        assert_eq!(log.finish().stop, None);
        old = new;
    }
    let mut again = runtime();
    crate::input_log::replay_log(&mut again, &read(&old)).unwrap();
    let replayed = again.presentation_frame().unwrap().header.sequence;
    assert_eq!(replayed, watch.sequence);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the old engine's log ends with its own "log behind" line, its frame late and its host on
// battery, all three on its last frame. The engine that takes over has caught up with its disk, has
// made no late frame and has been told nothing of its power, and its own watches start with nothing
// raised, so they write no record that clears any of them. The resume does: the first frame has none.
// A replay of the new log gives the same.
// REQ: OA-REG-078, OA-REG-109
#[test]
fn what_the_old_engine_said_of_itself_does_not_stand_after_a_resume() {
    let dir = scratch("standing");
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    let step = |second| LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: crate::commands::read_stamp(),
    };
    let said = |runtime: &RegionalRuntime| -> Vec<&'static str> {
        let frame = runtime.presentation_frame().unwrap();
        ["LOG BEHIND", "PICTURE LATE", "ON BATTERY"]
            .into_iter()
            .filter(|words| {
                let mut statuses = frame.statuses.iter();
                statuses.any(|status| status.text.as_str().contains(words))
            })
            .collect()
    };
    let mut runtime = self::runtime();
    let model = regional_adaptation_sha256(&runtime);
    let old = dir.join("old.log");
    let mut log = FileLog::create(&old, model).unwrap();
    crate::input_log_audit::start(&mut log, &mut runtime).unwrap();
    for input in [
        step(1),
        LogInput::LogBehind { lag: 4 },
        LogInput::HostNotice {
            class: crate::host_faults::CLASS_LATE,
            value: 400,
        },
        LogInput::Power {
            on_mains: false,
            runtime_left_s: 0,
        },
        step(2),
    ] {
        log.apply(&mut runtime, &input);
    }
    assert_eq!(said(&runtime), ["LOG BEHIND", "PICTURE LATE", "ON BATTERY"]);
    assert_eq!(log.finish().stop, None);

    let mut runtime = self::runtime();
    let new = dir.join("new.log");
    let fresh = FileLog::create(&new, model).unwrap();
    let (mut log, _) = crate::input_log_recover::resume(&old, None, fresh, &mut runtime).unwrap();
    log.apply(&mut runtime, &step(3));
    assert_eq!(said(&runtime), [""; 0]);
    assert_eq!(log.finish().stop, None);
    let mut again = self::runtime();
    crate::input_log::replay_log(&mut again, &read(&new)).unwrap();
    assert_eq!(said(&again), [""; 0]);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the writer is held, so five steps have three "log behind" records beside them, which the
// log adds by itself; then the engine says that its picture is late and its host on battery. What the
// live log kept of all that is, byte for byte, what a rebuild reads from the log and what the rebuilt
// log keeps. A record the live log left out, or a second rule for it, would move the count or a flag.
// Its setup records are the one it was given.
// REQ: OA-REG-156
#[test]
fn the_live_log_keeps_of_its_session_what_a_rebuild_reads() {
    let dir = scratch("live-carried");
    let path = dir.join("run.log");
    let mut runtime = runtime();
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    let setup = LogInput::SeparationSettings(Default::default());
    let mut kept = Setup::default();
    kept.note(&setup, &log.apply(&mut runtime, &setup).evidence);
    let release = log.hold_writer_for_test();
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    for second in 1..=5 {
        let input = LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::scale_recovery::second_stamp(second),
        };
        log.apply(&mut runtime, &input);
    }
    release.send(()).unwrap();
    let late = LogInput::HostNotice {
        class: crate::host_faults::CLASS_LATE,
        value: 2,
    };
    let power = LogInput::Power {
        on_mains: false,
        runtime_left_s: 600,
    };
    let old = LogInput::HostNotice {
        class: crate::host_faults::CLASS_STATE_OLD,
        value: 12,
    };
    for input in [late, power, old] {
        log.apply(&mut runtime, &input);
    }
    let live = encoded(&log.beside().carried);
    assert_eq!(log.beside().setup, kept);
    let records = log.beside().carried.records;
    let summary = log.finish();
    assert_eq!(records, summary.records);
    assert_eq!(records, 1 + 5 + 3 + 3);

    let mut fresh = self::runtime();
    let adaptation = regional_adaptation_sha256(&fresh);
    let mut reader = StreamReader::new(open_log(&path).unwrap(), &adaptation).unwrap();
    let mut rebuilt = FileLog::create(&dir.join("new.log"), adaptation).unwrap();
    rebuilt.begin_rebuild();
    let (mut carried, mut answers) = (Carried::default(), Answers::default());
    let reached = (&mut carried, &mut answers);
    let fault = apply_records(
        &mut reader,
        &mut rebuilt,
        &mut fresh,
        reached,
        &mut |_, _| (),
    );
    assert_eq!(fault, Ok(None));
    assert_eq!(encoded(&carried), live);
    assert_eq!(encoded(&rebuilt.beside().carried), live);
    assert_eq!(rebuilt.beside().setup, kept);
    let _ = std::fs::remove_dir_all(&dir);
}

fn encoded(carried: &Carried) -> Vec<u8> {
    let mut enc = oa_field_codec::Enc::new();
    carried_encode(carried, &mut enc);
    enc.bytes
}
