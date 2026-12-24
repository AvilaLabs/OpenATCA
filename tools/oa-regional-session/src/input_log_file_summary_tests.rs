//! The line a finished run prints about its log, and the strict form's refusal of an input the
//! runtime refuses.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{fault_text, replay_lines_from, FileLog, LogSummary};
use crate::input_log::{InputSide, LogInput, LogStop};
use crate::runtime::regional_adaptation_sha256;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};

// Derivation: the line is the three counts, and when logging stopped it adds the stop's record
// count, its reason and the count of inputs not logged, in that order.
// REQ: OA-REG-078
#[test]
fn the_summary_line_is_exact_with_and_without_a_stop() {
    let mut summary = LogSummary {
        durable: None,
        records: 12,
        syncs: 5,
        failures: 0,
        tail: [0; 32],
        stop: None,
        unlogged: 0,
        note: None,
        stop_file_missing: None,
        unanswered: Vec::new(),
        next_file_fault: None,
    };
    assert_eq!(
        summary.line(),
        "input log: 12 records, 5 fsyncs, 0 failures"
    );
    summary.failures = 1;
    summary.unlogged = 4;
    summary.stop = Some(LogStop {
        records: 9,
        reason: "input log full".into(),
    });
    assert_eq!(
        summary.line(),
        "input log: 12 records, 5 fsyncs, 1 failures; INPUT LOG STOPPED after 9 records \
         (input log full), 4 inputs not logged"
    );
}

// The strict form returns the runtime's own refusal as an error, and an applied input as Ok.
// REQ: OA-REG-078
#[test]
fn the_strict_form_returns_a_refusal_and_passes_an_applied_input() {
    let dir = std::env::temp_dir().join(format!("oa-strict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let mut log =
        FileLog::create(&dir.join("run.log"), regional_adaptation_sha256(&runtime)).unwrap();
    // No manifest path is configured, so enabling MSAW from one is refused.
    let Err(refused) = log.apply_strict(&mut runtime, &LogInput::EnableMsaw { cutoff_ms: 0 })
    else {
        panic!("a refused input is an error")
    };
    assert!(refused.contains("no MSAW manifest path"), "{refused}");
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 200,
        variant: LoadVariant::Conus,
    });
    let step = LogInput::Step {
        batch: load.batch(1).unwrap(),
        stamp: crate::commands::read_stamp(),
    };
    let applied = log.apply_strict(&mut runtime, &step).unwrap();
    assert!(
        applied.evidence.line().starts_with("frame"),
        "{}",
        applied.evidence.line()
    );
    drop(log);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: one line per record, its number, a tab and its evidence line, in order. A last record
// that isn't whole ends the replay with a fault that names it, after the lines before it.
// REQ: OA-REG-077
#[test]
fn a_replay_gives_one_numbered_line_per_record_and_names_the_torn_one() {
    let dir = std::env::temp_dir().join(format!("oa-lines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("run.log");
    let fresh = || new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let mut live = fresh();
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&live)).unwrap();
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    let mut expected = Vec::new();
    for second in 1..=2 {
        let step = LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::commands::read_stamp(),
        };
        let applied = log.apply_strict(&mut live, &step).unwrap();
        expected.push(format!("{}\t{}", second - 1, applied.evidence.line()));
    }
    drop(log);
    let bytes = oa_sealed::read(&path).unwrap();
    let (lines, fault) = replay_lines_from(&mut fresh(), &mut InputSide::none(), bytes.as_slice());
    assert!(fault.is_none());
    assert_eq!(lines, expected);
    let torn = bytes.get(..bytes.len() - 1).unwrap();
    let (lines, fault) = replay_lines_from(&mut fresh(), &mut InputSide::none(), torn);
    assert_eq!(lines, expected.get(..1).unwrap());
    let fault = fault.expect("a torn record is a fault");
    assert_eq!(fault.record, 1);
    assert_eq!(
        fault_text(&fault),
        format!("log refused at record 1: {}", fault.reason)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
