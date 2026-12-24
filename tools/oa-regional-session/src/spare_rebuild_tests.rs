#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::input_log_file::evidence_path;
use crate::scale_load::{LoadSpec, LoadVariant};
use crate::scale_recovery::{copy_prefix, record};
use crate::scale_run::{centre_for, new_runtime, profile_for, RunConfig};
use std::path::PathBuf;

/// A directory and the log a 30-aircraft load wrote in it: 2 s of warm-up and 3 s measured are 5
/// cutoffs, so 5 records, each the evidence line of one published frame.
pub(crate) fn written(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("oa-spare-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let log = dir.join("session.oalog");
    let config = RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        },
        seconds: 3,
        warmup_s: 2,
        render: false,
        msaw: false,
        ca_reference: false,
    };
    assert_eq!(record(&config, &log).unwrap().records, 5);
    (dir, log)
}

pub(crate) fn runtime(variant: LoadVariant) -> RegionalRuntime {
    new_runtime(centre_for(variant), profile_for(false), false).unwrap()
}

/// Copies `log` (cut to `keep` bytes) and `evidence` (`edit` applied to its text) to `name` in `dir`.
fn variant(
    dir: &Path,
    log: &Path,
    name: &str,
    keep: Option<usize>,
    edit: impl Fn(&str) -> String,
) -> PathBuf {
    let mut bytes = bytes_of(log).unwrap();
    if let Some(keep) = keep {
        bytes.truncate(keep);
    }
    let copy = dir.join(name);
    std::fs::write(&copy, bytes).unwrap();
    let text = text_of(evidence_path(log)).unwrap();
    std::fs::write(evidence_path(&copy), edit(&text)).unwrap();
    copy
}

pub(crate) fn bytes_of(path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    oa_sealed::open_regular(path.as_ref())
        .map_err(std::io::Error::other)?
        .0
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn text_of(path: impl AsRef<Path>) -> std::io::Result<String> {
    bytes_of(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn same(text: &str) -> String {
    text.to_owned()
}

/// Bytes of the header and the first `n` records.
pub(crate) fn end_of(log: &Path, n: u64) -> usize {
    let mut file = oa_sealed::open_regular(log).unwrap().0;
    let mut sink = Vec::new();
    copy_prefix(&mut file, &mut sink, n - 1).unwrap() as usize
}

fn rebuild_of(log: &Path, mode: Mode) -> Result<Rebuilt, String> {
    rebuild(
        runtime(LoadVariant::Conus),
        log,
        &evidence_path(log),
        mode,
        None,
    )
}

// Derivation: the log holds 5 records and the evidence file 5 lines. Every one is compared and equal,
// so 5 records are applied and 5 verified, with nothing cut and no evidence beyond the log; the last
// verified frame is the one of record 4, and its digests are the ones on the evidence file's last line.
// REQ: OA-REG-104
#[test]
fn a_finished_log_rebuilds_with_every_record_verified() {
    let (dir, log) = written("finished");
    let built = rebuild_of(&log, Mode::Finished).unwrap();
    assert_eq!((built.records, built.verified), (5, 5));
    assert_eq!((built.evidence_ahead, built.cut_bytes), (0, 0));
    let last = built.last_frame.clone().unwrap();
    assert_eq!(last.record, 4);
    let evidence = text_of(evidence_path(&log)).unwrap();
    let line = evidence.lines().last().unwrap();
    let cells: Vec<&str> = line.split('\t').collect();
    assert_eq!((cells[0], cells[1]), ("4", "frame"));
    assert_eq!(cells[3], to_hex(&last.frame));
    assert_eq!(cells[4], to_hex(&last.pixels));
    assert_eq!(cells[5], to_hex(&last.state));
    assert_eq!(cells[6], to_hex(&last.alerts));
    assert_eq!(cells[7], to_hex(&last.entry));
    assert_ne!(built.evidence_sha256, [0; 32]);
    assert!(built
        .text()
        .contains(&format!("safety_alerts_sha256\t{}", cells[6])));
    // The same log rebuilt again gives the same digest of the evidence.
    assert_eq!(rebuild_of(&log, Mode::Finished).unwrap(), built);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: record 4 is cut at 1, 13 (its whole head), 14 and its last byte short. A log being
// written ends so; in live mode the rebuild stops at record 3's end (4 records), cuts exactly the
// bytes after it, and counts the evidence line of the cut record as ahead of the log. A finished
// log with the same bytes is refused at record 4.
// REQ: OA-REG-104
#[test]
fn a_log_cut_mid_record_rebuilds_to_the_last_whole_record_when_live_and_is_refused_when_finished() {
    let (dir, log) = written("cut");
    let (four, five) = (end_of(&log, 4), end_of(&log, 5));
    for extra in [1, 13, 14, five - four - 1] {
        let cut = variant(&dir, &log, "cut.oalog", Some(four + extra), same);
        let built = rebuild_of(&cut, Mode::Live).unwrap();
        assert_eq!((built.records, built.verified), (4, 4), "{extra}");
        assert_eq!(built.cut_bytes, extra as u64, "{extra}");
        assert_eq!(built.evidence_ahead, 1, "{extra}");
        assert_eq!(built.last_frame.unwrap().record, 3, "{extra}");
        let _ = std::fs::remove_file(&cut);
        let _ = std::fs::remove_file(evidence_path(&cut));
        let cut = variant(&dir, &log, "cut.oalog", Some(four + extra), same);
        let refused = rebuild_of(&cut, Mode::Finished).unwrap_err();
        assert!(
            refused.contains("record 4") && refused.contains("truncated"),
            "{refused}"
        );
        let _ = std::fs::remove_file(&cut);
        let _ = std::fs::remove_file(evidence_path(&cut));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a log cut exactly after record 2 has 3 records and its evidence 5 lines: live mode
// rebuilds 3 and counts 2 ahead; a log of 5 records with evidence of 2 lines and a half-written third
// verifies 2 and leaves 3 unchecked, because the half line is not yet a line.
// REQ: OA-REG-104
#[test]
fn the_log_and_the_evidence_may_each_run_ahead_of_the_other_when_live() {
    let (dir, log) = written("ahead");
    let cut = variant(&dir, &log, "cut.oalog", Some(end_of(&log, 3)), same);
    let built = rebuild_of(&cut, Mode::Live).unwrap();
    assert_eq!(
        (built.records, built.verified, built.evidence_ahead),
        (3, 3, 2)
    );
    let behind = variant(&dir, &log, "behind.oalog", None, |text| {
        let lines: Vec<&str> = text.lines().collect();
        format!("{}\n{}\n{}", lines[0], lines[1], &lines[2][..10])
    });
    let built = rebuild_of(&behind, Mode::Live).unwrap();
    assert_eq!(
        (built.records, built.verified, built.evidence_ahead),
        (5, 2, 0)
    );
    assert_eq!(built.last_frame.unwrap().record, 1);
    // A finished log that has more records than evidence is a difference.
    let refused = rebuild_of(&behind, Mode::Finished).unwrap_err();
    assert!(refused.starts_with("record 2"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: one byte of record 2's body is flipped. The record's own digest no longer matches, so
// the rebuild stops at record 2 with the fault, in either mode: a whole record that does not verify
// is never taken for a torn end.
// REQ: OA-REG-104
#[test]
fn a_flipped_byte_in_the_log_is_refused_at_its_record() {
    let (dir, log) = written("flip");
    let at = end_of(&log, 2) + 20;
    let flipped = variant(&dir, &log, "flip.oalog", None, same);
    let mut bytes = bytes_of(&flipped).unwrap();
    bytes[at] ^= 1;
    std::fs::write(&flipped, bytes).unwrap();
    for mode in [Mode::Finished, Mode::Live] {
        let refused = rebuild_of(&flipped, mode).unwrap_err();
        assert!(
            refused.contains("record 2") && refused.contains("record digest mismatch"),
            "{refused}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: one digest on record 3's frame line is changed. Records 0 to 2 match, record 3 is the
// first that differs, and the message names it and the digest: a cell of the frame line (after the
// record number and the word) is one digest, so changing the pixel cell names "pixels", and the two values are printed.
// REQ: OA-REG-104
#[test]
fn a_digest_that_differs_is_named_with_its_record() {
    let (dir, log) = written("digest");
    for (cell, name) in [
        (3usize, "frame"),
        (4, "pixels"),
        (5, "state"),
        (6, "alerts"),
        (7, "entry"),
    ] {
        let changed = variant(&dir, &log, "changed.oalog", None, |text| {
            let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let mut cells: Vec<String> = lines[3].split('\t').map(str::to_owned).collect();
            assert_eq!(cells[1], "frame");
            cells[cell] = "1".repeat(64);
            lines[3] = cells.join("\t");
            lines.join("\n") + "\n"
        });
        for mode in [Mode::Finished, Mode::Live] {
            let refused = rebuild_of(&changed, mode).unwrap_err();
            assert!(
                refused.starts_with(&format!("record 3: the {name} digest of the frame differs")),
                "{refused}"
            );
            assert!(
                refused.contains(&"1".repeat(64))
                    && refused.contains("live:")
                    && refused.contains("replay:")
            );
        }
        let _ = std::fs::remove_file(&changed);
        let _ = std::fs::remove_file(evidence_path(&changed));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the first line, a frame's, is made another kind of line: the message names record 0
// and prints both lines without naming a digest. A complete line left after the last record is a
// difference in a finished log and the evidence running ahead in a live one.
// REQ: OA-REG-104
#[test]
fn a_line_that_is_not_a_frame_differs_by_its_text() {
    let (dir, log) = written("text");
    let changed = variant(&dir, &log, "changed.oalog", None, |text| {
        text.replacen("frame\t", "done\t", 1)
    });
    let refused = rebuild_of(&changed, Mode::Finished).unwrap_err();
    assert!(
        refused.starts_with("record 0: the evidence line differs"),
        "{refused}"
    );
    let cut = variant(&dir, &log, "extra.oalog", None, |text| {
        format!("{text}frame\textra\n")
    });
    let refused = rebuild_of(&cut, Mode::Finished).unwrap_err();
    assert!(
        refused.contains("record 5: replay ends before the live evidence"),
        "{refused}"
    );
    let live = rebuild_of(&cut, Mode::Live).unwrap();
    assert_eq!(
        (live.records, live.verified, live.evidence_ahead),
        (5, 5, 1)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: one byte of the adaptation digest in the log's header is changed, which is what a log
// written for another adaptation looks like. The log is refused at record 0 by the words "different
// adaptation", with the log's digest (the changed one) and the session's printed, in both modes.
// REQ: OA-REG-104
#[test]
fn a_log_from_another_adaptation_is_refused_by_name() {
    let (dir, log) = written("adaptation");
    let ours = regional_adaptation_sha256(&runtime(LoadVariant::Conus));
    let other = variant(&dir, &log, "other.oalog", None, same);
    let mut bytes = bytes_of(&other).unwrap();
    bytes[20] ^= 1;
    std::fs::write(&other, bytes).unwrap();
    let mut theirs = ours;
    theirs[12] ^= 1;
    for mode in [Mode::Finished, Mode::Live] {
        let refused = rebuild_of(&other, mode).unwrap_err();
        assert!(
            refused.contains("log refused at record 0: log was written for a different adaptation"),
            "{refused}"
        );
        assert!(
            refused.contains(&to_hex(&theirs)) && refused.contains(&to_hex(&ours)),
            "{refused}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the lines file gets "record<TAB>line" for each of the 5 records, and those lines are the
// evidence file's own, so two rebuilds on one log write the same file and a difference between builds
// can be located to a record.
// REQ: OA-REG-104
#[test]
fn the_record_lines_are_the_live_evidence_and_two_rebuilds_write_the_same() {
    let (dir, log) = written("lines");
    let (a, b) = (dir.join("a.lines"), dir.join("b.lines"));
    for file in [&a, &b] {
        rebuild(
            runtime(LoadVariant::Conus),
            &log,
            &evidence_path(&log),
            Mode::Finished,
            Some(file),
        )
        .unwrap();
    }
    let (a, b) = (text_of(&a).unwrap(), text_of(&b).unwrap());
    assert_eq!(a, b);
    let evidence = text_of(evidence_path(&log)).unwrap();
    assert_eq!(a, evidence);
    // A lines file that exists is not overwritten.
    let again = rebuild(
        runtime(LoadVariant::Conus),
        &log,
        &evidence_path(&log),
        Mode::Finished,
        Some(&dir.join("a.lines")),
    );
    assert!(again.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A log whose first record is the mode of a training session, written in `dir`.
pub(crate) fn training_log(dir: &Path) -> PathBuf {
    let mut session = crate::input_log::LoggedSession::new(
        runtime(LoadVariant::Conus),
        Vec::new(),
        1_000,
        1 << 24,
    )
    .unwrap();
    session
        .apply(&crate::input_log::LogInput::Training)
        .unwrap();
    let log = dir.join("training.oalog");
    std::fs::write(&log, session.into_log().into_inner()).unwrap();
    log
}

// REQ: OA-TRN-007
#[test]
fn a_spare_does_not_follow_a_training_log_and_says_why_and_a_live_log_is_followed() {
    let (dir, live) = written("training-link");
    let log = training_log(&dir);
    let refused = rebuild_of(&log, Mode::Finished).unwrap_err();
    assert!(
        refused.starts_with("TRAINING REFUSES A LIVE NODE LINK: "),
        "{refused}"
    );
    assert!(
        refused.ends_with("1 REFUSED; correct the options and start again"),
        "{refused}"
    );
    // Refused before the evidence is looked for, so the missing evidence file is not the reason.
    assert!(!evidence_path(&log).exists());
    // The live log of the same directory is followed as it was.
    assert!(rebuild_of(&live, Mode::Finished).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the log of a training run is written in two parts, 45 bytes and then, 200 ms later,
// the rest. 45 bytes are the header and part of the first record, too few to say what it is. The
// spare waits for the whole record and then refuses the link; judged on the first part it would
// have taken the log for a live one and applied the record.
// REQ: OA-TRN-007, OA-REG-104
#[test]
fn a_spare_waits_for_the_first_record_of_a_live_log_before_it_judges_it() {
    let (dir, _) = written("training-wait");
    let log = training_log(&dir);
    let bytes = bytes_of(&log).unwrap();
    std::fs::write(&log, &bytes[..45]).unwrap();
    std::fs::write(evidence_path(&log), "").unwrap();
    let rest = {
        let (log, bytes) = (log.clone(), bytes.clone());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            // seal-allow: test appends to the log it wrote in its temp dir
            std::fs::OpenOptions::new()
                .append(true)
                .open(log)
                .unwrap()
                .write_all(&bytes[45..])
                .unwrap();
        })
    };
    let refused = rebuild_of(&log, Mode::Live).unwrap_err();
    rest.join().unwrap();
    assert!(
        refused.starts_with("TRAINING REFUSES A LIVE NODE LINK: "),
        "{refused}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a live log whose first record is never finished is not judged: after the wait the
// spare says so and applies nothing.
// REQ: OA-TRN-007, OA-REG-104
#[test]
fn a_spare_gives_up_on_a_live_log_whose_first_record_is_never_whole() {
    let (dir, _) = written("training-never");
    let log = training_log(&dir);
    let bytes = bytes_of(&log).unwrap();
    std::fs::write(&log, &bytes[..45]).unwrap();
    std::fs::write(evidence_path(&log), "").unwrap();
    let refused = rebuild_of(&log, Mode::Live).unwrap_err();
    assert!(
        refused.contains("first record of the log is not whole"),
        "{refused}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
