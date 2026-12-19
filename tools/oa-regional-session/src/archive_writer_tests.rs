//! The archive writer (OA-REG-097, OA-REG-116): on a healthy disk the files are what the loop
//! used to write itself, byte for byte; on a disk that does not answer the loop is never held up,
//! what cannot be written is counted and told, and the window of the journal is not overwritten
//! before its rows are on disk.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::operator_frames::{FrameRing, FRAMES_LOG_FILE};
use crate::operator_journal::{
    operator_journal_bytes, operator_journal_push, OperatorJournal, JOURNAL_LOG_FILE,
};
use crate::step_io::arm_stall;

/// A call that does not return for as long as the process lives.
const FOREVER: Duration = Duration::from_secs(24 * 3600);
/// The longest a call that makes no call on the disk may take, on a loaded machine.
const QUICK: Duration = Duration::from_millis(250);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-archive-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha(bytes: &[u8]) -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(bytes))
}

/// The names in `dir` with the hash of each file, as one hash.
fn tree_hash(dir: &Path) -> String {
    // seal-allow: test lists the frame files it wrote in its temp dir
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut all = String::new();
    for name in names {
        let bytes = oa_sealed::read(dir.join(&name)).unwrap();
        all.push_str(&format!("{name}\t{}\n", sha(&bytes)));
    }
    sha(all.as_bytes())
}

fn wait_idle(archive: &Archive) {
    while !archive.idle() {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The frame files of the golden scenario: the report and the picture of `sequence`.
fn golden_files(sequence: u64) -> (Vec<u8>, Vec<u8>) {
    let make = |n: usize| {
        format!("frame {sequence} file {n}\n")
            .repeat(sequence as usize * 7)
            .into_bytes()
    };
    (make(0), make(1))
}

// Derivation: ten frames through a ring of three, as the loop wrote them itself before the writer:
// the files, `frames.log` and the manifest are what that code gave, byte for byte. The digests were
// taken on the code before the change (the ring writing its own files), with the same frames.
// REQ: OA-REG-097
#[test]
fn the_frames_the_writer_writes_are_byte_for_byte_the_files_the_loop_wrote() {
    let dir = scratch("golden-frames");
    let archive = Archive::new(&dir);
    let mut ring = FrameRing::with_capacity(&dir, 3).through(archive.clone());
    for sequence in 1..=10u64 {
        let (report, ppm) = golden_files(sequence);
        assert!(archive.submit_frame(sequence, report, ppm));
        ring.push(sequence, format!("frame\t{sequence}\tx\n"))
            .unwrap();
    }
    archive
        .drain_until(Instant::now() + Duration::from_secs(10))
        .unwrap();
    assert_eq!(
        tree_hash(&dir),
        "2bb1f40acf6f37eb4a13fd1e44ced697164e0c04022104fa4c54a36870dd81ba"
    );
    assert_eq!(
        sha(ring.manifest().unwrap().as_bytes()),
        "7f6b8cb521771d1aa988a666cac0bdba839ffa5d8da8cc0ebc0af096dd1d00f2"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The journal of the golden scenario, pushed through the writer: 3,000 rows in a window of 1,000
/// bytes, a digest left for later every fiftieth row and patched seven rows after.
fn journal_scenario(journal: &mut OperatorJournal, archive: &Archive) {
    let mut waiting: Vec<usize> = Vec::new();
    for n in 0..3_000usize {
        if n % 50 == 0 {
            let head = format!("CONSOLE\t{n}\t");
            let at = journal.end() + head.len();
            operator_journal_push(journal, format!("{head}{}\n", "g".repeat(64))).unwrap();
            waiting.push(at);
            journal.set_pin(waiting.first().copied());
        } else {
            operator_journal_push(journal, format!("ROW\t{n}\t{}\n", "x".repeat(n % 37))).unwrap();
        }
        if n % 50 == 7 {
            let at = waiting.remove(0);
            journal.patch(at, format!("{n:064x}").as_bytes()).unwrap();
            journal.set_pin(waiting.first().copied());
        }
        // The rows come far faster than a disk answers, which a session's never do: which rows
        // move is decided by the rows, so the test lets each spill land before the next row.
        wait_idle(archive);
    }
}

// Derivation: the journal's log and window, through the writer, are what the journal gave when it
// wrote its own log: the same bytes in the log, the same window, the same count of rows and bytes
// moved. Taken on the code before the change.
// REQ: OA-REG-097
#[test]
fn the_journal_log_and_window_through_the_writer_are_byte_for_byte_what_the_journal_gave() {
    let dir = scratch("golden-journal");
    let archive = Archive::new(&dir);
    let path = dir.join(JOURNAL_LOG_FILE);
    let mut journal = OperatorJournal::with_window(1_000);
    journal.spill_through(&path, archive.clone());
    journal_scenario(&mut journal, &archive);
    archive
        .drain_until(Instant::now() + Duration::from_secs(10))
        .unwrap();
    journal.reap();
    assert_eq!(
        sha(&oa_sealed::read(&path).unwrap()),
        "823264ebbb041a95805b2a6394fb119c7b93252ab49cd5ea9dca960d7630a9d4"
    );
    assert_eq!(
        sha(operator_journal_bytes(&journal)),
        "c1661efebf02fe9aacb97ad77dd7dac00ebda2551bcb7e2dd4ecc2b069d7c3d2"
    );
    assert_eq!(
        journal.moved().map(|(_, rows, bytes)| (rows, bytes)),
        Some((2973, 84989))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the picture's files do not answer, for ever. The loop hands frames over without
// waiting; the queue takes frames up to its bytes and no more; a frame it cannot take is counted
// with its sequence and is not written; none of these calls waits for the disk.
// REQ: OA-REG-097
#[test]
fn a_frame_file_that_does_not_answer_never_holds_the_loop_and_what_is_not_taken_is_counted() {
    let dir = scratch("frames-hung");
    arm_stall(&dir, "archive-frame", FOREVER);
    let archive = Archive::new(&dir);
    let picture = 20 * 1024 * 1024;
    let mut took = Duration::ZERO;
    let mut taken = 0;
    for sequence in 1..=6u64 {
        let began = Instant::now();
        taken +=
            usize::from(archive.submit_frame(sequence, vec![b'r'; 1_000], vec![b'p'; picture]));
        took = took.max(began.elapsed());
    }
    assert!(took < QUICK, "a frame handed over took {took:?}");
    // 20 MiB each: three fit in 64 MiB, the other three are not taken.
    assert_eq!(taken, 3);
    assert_eq!(archive.frames_failed(), 3);
    assert_eq!(archive.failed_span(), Some((4, 6)));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a frame whose files the disk refuses is marked in the row that goes to `frames.log`
// when it leaves the ring, and counted in the manifest with its first and last sequence.
// REQ: OA-REG-097
#[test]
fn a_frame_the_disk_refused_is_marked_in_frames_log_and_stated_in_the_manifest() {
    let dir = scratch("frames-refused");
    // The report's file is there already, so the new one cannot be created.
    std::fs::write(dir.join("frame-0002.txt"), b"in the way").unwrap();
    let archive = Archive::new(&dir);
    let mut ring = FrameRing::with_capacity(&dir, 1).through(archive.clone());
    for sequence in 1..=3u64 {
        assert!(archive.submit_frame(sequence, b"r".to_vec(), b"p".to_vec()));
        ring.push(sequence, format!("frame\t{sequence}\n")).unwrap();
    }
    archive
        .drain_until(Instant::now() + Duration::from_secs(10))
        .unwrap();
    let log = String::from_utf8(oa_sealed::read(dir.join(FRAMES_LOG_FILE)).unwrap()).unwrap();
    assert_eq!(log, "frame\t1\nframe\t2\tfile_not_written\n");
    let manifest = ring.manifest().unwrap();
    assert!(
        manifest.contains("frame_files_not_written\t1\t2\t2\n"),
        "{manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a session that is not live (a script) runs faster than the disk. Six frames of 20 MiB
// are more than the queue's 64 MiB, and the first is held for 300 ms: the paced writer refuses the
// fourth (the test above), and the unpaced one waits for room and writes all six, none lost.
// REQ: OA-REG-097
#[test]
fn an_unpaced_session_waits_for_room_and_loses_no_frame_to_speed() {
    let dir = scratch("unpaced");
    arm_stall(&dir, "archive-frame", Duration::from_millis(300));
    let archive = Archive::new(&dir);
    archive.set_unpaced();
    let picture = 20 * 1024 * 1024;
    for sequence in 1..=6u64 {
        assert!(archive.submit_frame(sequence, vec![b'r'; 1_000], vec![b'p'; picture]));
    }
    assert_eq!(archive.frames_failed(), 0);
    archive
        .drain_until(Instant::now() + Duration::from_secs(30))
        .unwrap();
    for sequence in 1..=6u64 {
        assert!(dir.join(format!("frame-{sequence:04}.ppm")).is_file());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the same session with the frame files hung for good. The wait for room ends at its
// limit (a second here, ten in the engine), the frame that waited is counted not written, and no
// later submit waits again: the session goes on as a paced one, and the close names the files.
// REQ: OA-REG-116
#[test]
fn an_unpaced_wait_for_room_that_runs_out_is_the_last_and_the_frame_is_told() {
    let dir = scratch("unpaced-hung");
    arm_stall(&dir, "archive-frame", FOREVER);
    let archive = Archive::new(&dir);
    archive.set_unpaced();
    archive.set_room_wait_for_test(Duration::from_secs(1));
    // The submits run on a thread the test gives a bound to, so that a wait that never ends fails
    // the test and does not hang it.
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let picture = 20 * 1024 * 1024;
        let mut results = Vec::new();
        let mut slowest_after = Duration::ZERO;
        for sequence in 1..=6u64 {
            let began = Instant::now();
            results.push(archive.submit_frame(sequence, vec![b'r'; 1_000], vec![b'p'; picture]));
            if sequence > 4 {
                slowest_after = slowest_after.max(began.elapsed());
            }
        }
        let _ = send.send((results, archive.frames_failed(), slowest_after));
    });
    let (results, failed, slowest_after) = receive
        .recv_timeout(Duration::from_secs(20))
        .expect("the wait for room ends at its limit");
    // Three fit; the fourth waited its second and was not taken; the next two did not wait at all.
    assert_eq!(results, [true, true, true, false, false, false]);
    assert_eq!(failed, 3);
    assert!(
        slowest_after < Duration::from_millis(500),
        "{slowest_after:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a frame leaves the ring and its row cannot be written to `frames.log` (the name is a
// folder). The two files stay where they are, so the hash of what they held is not lost with the
// row; they are counted as not removed, and the lost row is counted.
// REQ: OA-REG-097
#[test]
fn the_files_of_a_frame_stay_when_its_row_in_frames_log_was_lost() {
    let dir = scratch("row-lost");
    std::fs::create_dir(dir.join(FRAMES_LOG_FILE)).unwrap();
    let archive = Archive::new(&dir);
    let mut ring = FrameRing::with_capacity(&dir, 1).through(archive.clone());
    for sequence in 1..=2u64 {
        assert!(archive.submit_frame(sequence, b"r".to_vec(), b"p".to_vec()));
        ring.push(sequence, format!("frame\t{sequence}\n")).unwrap();
    }
    archive
        .drain_until(Instant::now() + Duration::from_secs(10))
        .unwrap();
    assert_eq!(archive.rows_lost(), 1);
    assert!(dir.join("frame-0001.txt").is_file());
    assert!(dir.join("frame-0001.ppm").is_file());
    assert_eq!(archive.removals_failed(), 2);
    let manifest = ring.manifest().unwrap();
    assert!(
        manifest.contains("frame_files_not_removed\t2\n"),
        "{manifest}"
    );
    assert!(manifest.contains("frames_log_rows_lost\t1\n"), "{manifest}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the same frame with a row the queue cannot take (the writer was given up): the files
// stay and are counted, as when the disk refused the row.
// REQ: OA-REG-097
#[test]
fn the_files_of_a_frame_stay_when_the_queue_cannot_take_its_row() {
    let dir = scratch("row-not-taken");
    arm_stall(&dir, "archive-frame", FOREVER);
    let archive = Archive::new(&dir);
    assert!(archive.submit_frame(1, b"r".to_vec(), b"p".to_vec()));
    // The writer is in its call: the close gives it up, and nothing is handed to it after.
    assert!(archive
        .drain_until(Instant::now() + Duration::from_millis(50))
        .is_err());
    std::fs::write(dir.join("frame-0002.txt"), b"r").unwrap();
    std::fs::write(dir.join("frame-0002.ppm"), b"p").unwrap();
    assert!(!archive.submit_log_row(
        2,
        "frame\t2\n".to_owned(),
        ["frame-0002.txt".to_owned(), "frame-0002.ppm".to_owned()]
    ));
    assert_eq!(archive.rows_lost(), 1);
    assert_eq!(archive.removals_failed(), 2);
    assert!(dir.join("frame-0002.txt").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a run of failures longer than the ring and longer than the old list of sixty-four:
// every frame's files are refused (they are there already), and every row that leaves the ring is
// marked, the first as the last; the rows still in the ring are marked in the manifest from the
// same list, though the failure was known after the row was made.
// REQ: OA-REG-097
#[test]
fn every_frame_of_a_long_run_of_failures_is_marked_in_the_log_and_in_the_manifest() {
    let dir = scratch("long-burst");
    let frames = 4 * crate::surveillance::MAX_FRAMES as u64 / 3 + 70;
    for sequence in 1..=frames {
        std::fs::write(dir.join(format!("frame-{sequence:04}.txt")), b"in the way").unwrap();
    }
    let archive = Archive::new(&dir);
    let mut ring = FrameRing::new(&dir).through(archive.clone());
    for sequence in 1..=frames {
        assert!(archive.submit_frame(sequence, b"r".to_vec(), b"p".to_vec()));
        ring.push(sequence, format!("frame\t{sequence}\n")).unwrap();
    }
    archive
        .drain_until(Instant::now() + Duration::from_secs(30))
        .unwrap();
    assert_eq!(archive.frames_failed(), frames);
    let log = String::from_utf8(oa_sealed::read(dir.join(FRAMES_LOG_FILE)).unwrap()).unwrap();
    let left = frames - crate::surveillance::MAX_FRAMES as u64;
    assert_eq!(log.lines().count() as u64, left);
    assert!(
        log.lines().all(|line| line.ends_with("\tfile_not_written")),
        "a row that left the ring unmarked"
    );
    let manifest = ring.manifest().unwrap();
    let kept: Vec<&str> = manifest
        .lines()
        .filter(|line| line.starts_with("frame\t"))
        .collect();
    assert_eq!(kept.len(), crate::surveillance::MAX_FRAMES);
    assert!(
        kept.iter().all(|line| line.ends_with("\tfile_not_written")),
        "a row in the ring unmarked"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the journal's log does not answer. The rows the window gave up stay in the window
// until they are on disk, so nothing is lost; the window fills; the journal says it cannot hold
// more (the entries that no longer fit are refused at its limit) and a push that does not fit is
// refused and counted; no call waits.
// REQ: OA-REG-116
#[test]
fn a_journal_log_that_does_not_answer_keeps_every_row_in_the_window_until_it_is_on_disk() {
    let dir = scratch("journal-hung");
    arm_stall(&dir, "archive-journal", FOREVER);
    let archive = Archive::new(&dir);
    let path = dir.join(JOURNAL_LOG_FILE);
    let mut journal = OperatorJournal::with_window(1_000);
    journal.spill_through(&path, archive.clone());
    let mut pushed = Vec::new();
    let mut took = Duration::ZERO;
    for n in 0..200 {
        let row = format!("ROW\t{n:04}\t{}\n", "y".repeat(40));
        let began = Instant::now();
        let kept =
            journal.can_hold(row.len()) && operator_journal_push(&mut journal, row.clone()).is_ok();
        took = took.max(began.elapsed());
        if kept {
            pushed.push(row);
        }
    }
    assert!(took < QUICK, "a push took {took:?}");
    assert!(pushed.len() < 200, "the window filled");
    assert!(
        pushed.len() > 1_000 / 50,
        "more than a window was kept: {}",
        pushed.len()
    );
    assert_eq!(
        operator_journal_bytes(&journal),
        pushed.concat().as_bytes(),
        "every row that was kept is still in the window, and the log has none of them"
    );
    assert!(!path.exists() || oa_sealed::read(&path).unwrap().is_empty());
    assert_eq!(
        journal.moved(),
        None,
        "nothing is said to be in the log that is not"
    );
    assert!(
        !journal.can_hold(60),
        "a row that does not fit is not taken"
    );
    assert!(operator_journal_push(&mut journal, "Z".repeat(60)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the journal's log is refused by the disk once. No spill is made after it (the log
// would have a gap in it), nothing is said to be moved that is not, and the window holds the rows.
// REQ: OA-REG-116
#[test]
fn a_journal_spill_the_disk_refuses_breaks_the_log_and_no_later_spill_is_made() {
    let dir = scratch("journal-refused");
    let archive = Archive::new(&dir);
    // The log's path is a directory: the append cannot be made.
    let path = dir.join(JOURNAL_LOG_FILE);
    std::fs::create_dir(&path).unwrap();
    let mut journal = OperatorJournal::with_window(1_000);
    journal.spill_through(&path, archive.clone());
    let mut kept = 0;
    for n in 0..100 {
        let row = format!("ROW\t{n:04}\t{}\n", "y".repeat(40));
        if journal.can_hold(row.len()) && operator_journal_push(&mut journal, row).is_ok() {
            kept += 1;
        }
        wait_idle(&archive);
        journal.reap();
    }
    assert!(archive.spill_broken());
    assert_eq!(archive.spill_failures(), 1);
    assert_eq!(journal.moved(), None);
    assert!(kept < 100 && kept > 10, "{kept}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the preference file's rename does not return. A reader of the file meanwhile gets the
// file that was there, whole; and the write that cannot be made is counted with its reason.
// REQ: OA-FLT-066
#[test]
fn a_reader_while_the_preferences_are_being_written_gets_the_last_complete_file() {
    let dir = scratch("prefs");
    let path = dir.join("preferences.tsv");
    std::fs::write(&path, b"OLD COMPLETE FILE\n").unwrap();
    arm_stall(&dir, "archive-preferences-rename", FOREVER);
    let archive = Archive::new(&dir);
    assert!(archive.submit_preferences(path.clone(), "NEW COMPLETE FILE\n".into()));
    // The new file is beside it, written and synced; the rename is the call that is held.
    let beside = dir.join("preferences.tsv.new");
    let began = Instant::now();
    while !beside.exists() && began.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(beside.exists());
    assert_eq!(oa_sealed::read(&path).unwrap(), b"OLD COMPLETE FILE\n");
    assert_eq!(
        archive.drain_until(Instant::now() + Duration::from_millis(300)),
        Err(1)
    );
    assert_eq!(archive.running(), PREFERENCES_FILE);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a preference write the disk refuses is counted with its reason, and the file that was
// there is not touched.
// REQ: OA-FLT-066
#[test]
fn a_preference_write_the_disk_refuses_is_counted_with_its_reason_and_leaves_the_file() {
    let dir = scratch("prefs-refused");
    let path = dir.join("preferences.tsv");
    std::fs::write(&path, b"OLD COMPLETE FILE\n").unwrap();
    // A directory where the new file would be: it cannot be created.
    std::fs::create_dir(dir.join("preferences.tsv.new")).unwrap();
    let archive = Archive::new(&dir);
    assert!(archive.submit_preferences(path.clone(), "NEW\n".into()));
    archive
        .drain_until(Instant::now() + Duration::from_secs(10))
        .unwrap();
    let (failed, reason) = archive.prefs_failed();
    assert_eq!(failed, 1);
    assert!(!reason.is_empty());
    assert_eq!(oa_sealed::read(&path).unwrap(), b"OLD COMPLETE FILE\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a healthy writer is empty after its work, and a hung one is given up at the limit with
// the count of what it did not write; nothing is handed to it after.
// REQ: OA-REG-116
#[test]
fn the_drain_says_what_was_not_written_and_gives_the_thread_up() {
    let dir = scratch("drain");
    let archive = Archive::new(&dir);
    assert!(archive.submit_frame(1, b"r".to_vec(), b"p".to_vec()));
    assert_eq!(
        archive.drain_until(Instant::now() + Duration::from_secs(10)),
        Ok(())
    );
    arm_stall(&dir, "archive-frame", FOREVER);
    for sequence in 2..=4 {
        assert!(archive.submit_frame(sequence, b"r".to_vec(), b"p".to_vec()));
    }
    let began = Instant::now();
    assert_eq!(
        archive.drain_until(Instant::now() + Duration::from_millis(200)),
        Err(3)
    );
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(
        !archive.submit_frame(5, b"r".to_vec(), b"p".to_vec()),
        "given up"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
