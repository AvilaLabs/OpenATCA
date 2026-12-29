//! The console's loop thread touches no file while a session runs (OA-REG-116). Every call that
//! reaches a file from the code a device session's loop runs is named here, with the part of the
//! session it belongs to, and a new one fails this test until someone has read it and named it.
//! The loop-time list is empty: a file call is allowed only at the start, in the close, on the
//! thread of a writer the loop hands the work to, or in a path the device session does not take.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::entry_inline_tests::{live_lines, text_of};
use std::collections::BTreeMap;
use std::path::Path;

/// Where in a session a file call is made. There is no loop-time part: a call that would be made
/// by the loop while the session runs is not allowed anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum When {
    /// Before the first frame: the session is not running yet, and a file that does not answer
    /// keeps it from starting, which is the answer to a console that cannot start.
    Start,
    /// In the close, which is bounded by its own limit and lists what did not answer.
    Close,
    /// A helper whose callers are named in this table, each in its own part.
    Helper,
    /// On the thread of the archive writer or of the log's writer, which the loop hands the work
    /// to through a bounded queue.
    Writer,
    /// In a path a device session does not take (a script, a replay, or a ring made without the
    /// archive writer, which only tests make).
    Elsewhere,
}

/// The files whose code the loop thread runs, the function, how many lines of it reach a file, the
/// part of the session, and why that is allowed.
const ALLOWED: &[(&str, &str, usize, When, &str)] = &[
    (
        "archive_writer.rs",
        "append_sync",
        5,
        When::Writer,
        "the closure of the archive writer: the append of a frames.log row or a journal spill, with its sync",
    ),
    (
        "archive_writer.rs",
        "submit_frame",
        2,
        When::Writer,
        "the closure the archive writer runs for a frame's two files; the loop only queues it",
    ),
    (
        "archive_writer.rs",
        "submit_log_row",
        1,
        When::Writer,
        "the closure the archive writer runs for a frame row and, once it is on disk, the removal of the frame's files",
    ),
    (
        "archive_writer.rs",
        "write_whole",
        4,
        When::Writer,
        "the closure of the archive writer that writes the preferences beside the file and renames it",
    ),
    (
        "input_log_file.rs",
        "create_new",
        3,
        When::Start,
        "the log is created, with its header, before the first input",
    ),
    (
        "input_log_file.rs",
        "emit",
        1,
        When::Writer,
        "the rolling log's compressed bytes, written inside the sink's queued write on the log writer's thread",
    ),
    (
        "input_log_file.rs",
        "flush",
        1,
        When::Writer,
        "the rolling log's flush, made inside the sink's queued write on the log writer's thread",
    ),
    (
        "input_log_file.rs",
        "follow",
        2,
        When::Writer,
        "the rolling evidence's chunks, written and removed on the log writer's thread",
    ),
    (
        "input_log_file.rs",
        "make_durable",
        1,
        When::Writer,
        "the sync of the log, on the log writer's thread once the writer is started (FileLog::create starts it; if the system gives no thread the log syncs beside the step, which the text of OS_FAULTS section 6 names)",
    ),
    (
        "input_log_file.rs",
        "open_log",
        1,
        When::Elsewhere,
        "the log is read by a replay, a recovery or a check, not by a running session",
    ),
    (
        "input_log_file.rs",
        "open_one",
        1,
        When::Elsewhere,
        "one file of a log or of its evidence, for the same readers",
    ),
    (
        "input_log_file.rs",
        "prepare_sync",
        1,
        When::Writer,
        "the sync job of a cutoff, run on the log writer's thread",
    ),
    (
        "input_log_file.rs",
        "roll",
        2,
        When::Writer,
        "the rolling log's change of chunk, made on the log writer's thread",
    ),
    (
        "input_log_file.rs",
        "sync_all",
        2,
        When::Writer,
        "the sync of the log and evidence files, on the log writer's thread or in the close",
    ),
    (
        "input_log_file.rs",
        "take_write",
        1,
        When::Writer,
        "the writes of the log, kept by the sink while the writer is on and written on the writer's thread",
    ),
    (
        "input_log_file.rs",
        "write",
        1,
        When::Writer,
        "the evidence's write, made on the log writer's thread behind the step (write_behind); in the close it is the close's",
    ),
    (
        "input_log_next.rs",
        "write",
        3,
        When::Writer,
        "the record that the log goes on, in the old file and synced, on the log writer's thread",
    ),
    (
        "input_log_next.rs",
        "make_next",
        6,
        When::Writer,
        "the log's next file, made, linked to its number and its name synced, on the log writer's thread",
    ),
    (
        "input_log_next.rs",
        "evidence_goes_on",
        1,
        When::Writer,
        "the sync of the old evidence file as the next is begun, on the log writer's thread",
    ),
    (
        "input_log_state_file.rs",
        "put",
        8,
        When::Helper,
        "the state beside a log's file, written, synced, linked to its name and its folder synced, on the state's own thread",
    ),
    (
        "log_stop.rs",
        "write_stop",
        4,
        When::Writer,
        "the stop file and its directory's sync, on the thread that is started for it alone when the log is seen stopped",
    ),
    (
        "log_stop.rs",
        "refuse_stale",
        2,
        When::Start,
        "the guard's word on the path and the look for another log's stop file, before the log is created",
    ),
    (
        "log_stop.rs",
        "read_stop_file",
        2,
        When::Elsewhere,
        "the stop file is read by a replay, a bundle or a restart, not by a running session",
    ),
    (
        "log_stop.rs",
        "not_found",
        1,
        When::Elsewhere,
        "whether the files of a session are beside its log, looked at by a replay, not by a running session",
    ),
    (
        "log_stop.rs",
        "in_journal",
        1,
        When::Elsewhere,
        "the journal is looked through by a replay, a bundle or a restart, not by a running session",
    ),
    (
        "log_stop.rs",
        "in_evidence",
        3,
        When::Elsewhere,
        "the evidence's end is read by a replay, a bundle or a restart, not by a running session",
    ),
    (
        "operator.rs",
        "close_output",
        7,
        When::Close,
        "the close: the files it reads for the manifest, the manifest and the directory's sync, in its one deadline",
    ),
    (
        "operator.rs",
        "write_completion_marker",
        9,
        When::Close,
        "the close's completion marker and the directory's sync, in the close's deadline",
    ),
    (
        "operator.rs",
        "close_records",
        1,
        When::Close,
        "the close of a session that ends in an error: the journal's file, written inside the gate",
    ),
    (
        "operator.rs",
        "close_session",
        1,
        When::Close,
        "the watcher's manifest write when the close was given up",
    ),
    (
        "operator.rs",
        "init_runner_with_holds",
        4,
        When::Start,
        "the output directory, the settings, the executable's hash, before the first frame; a session whose disk does not answer does not start",
    ),
    (
        "input_log_identity.rs",
        "identity_of",
        3,
        When::Close,
        "the close reads the two ends of the input log, 64 KiB each at the most, to name it in the manifest, inside the gate",
    ),
    (
        "input_log_identity.rs",
        "later_files",
        1,
        When::Close,
        "the open of each later file of the log, whose last is named the same way, inside the gate",
    ),
    (
        "input_log_identity.rs",
        "log_identity",
        1,
        When::Close,
        "the open of the log for that read",
    ),
    (
        "operator.rs",
        "load_acquisition",
        1,
        When::Start,
        "the file the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "load_code_bank",
        1,
        When::Start,
        "the file the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "load_model",
        1,
        When::Start,
        "the model the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "load_signin",
        1,
        When::Start,
        "the registry the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "load_sua",
        1,
        When::Start,
        "the file the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "load_terrain_volumes",
        1,
        When::Start,
        "the file the run was given, read before the first frame",
    ),
    (
        "operator.rs",
        "read_preferences",
        3,
        When::Start,
        "the preference file, read once when the console is made; the sign-out's write is the archive writer's",
    ),
    (
        "operator.rs",
        "run_script_session_with_files",
        1,
        When::Elsewhere,
        "a script session reads its script before it runs; it has no controller in front of it, and its journal is written by the close",
    ),
    (
        "operator.rs",
        "start_input",
        2,
        When::Start,
        "the recording (or, in training, the scenario) read before the first frame, by both kinds of session",
    ),
    (
        "operator.rs",
        "start_runtime",
        3,
        When::Start,
        "the refusal reports written when a package does not activate, before any frame",
    ),
    (
        "operator.rs",
        "write_new",
        6,
        When::Helper,
        "the helper that makes a new file; its callers are the start, the close and the archive writer, each named in this table",
    ),
    (
        "operator.rs",
        "write_processor_report",
        1,
        When::Start,
        "the report of a refused start",
    ),
    (
        "operator_sectors.rs",
        "load_sector_config",
        1,
        When::Start,
        "the file the run was given, read before the first frame",
    ),
    (
        "operator_frames.rs",
        "log_row",
        5,
        When::Elsewhere,
        "the ring's synchronous append, taken only by a ring made without the archive writer, which a device session never makes (`operator_loop_tests::a_session_with_a_controller_gives_its_frame_ring_the_archive_writer` shows the device session's start gives it)",
    ),
    (
        "operator_frames.rs",
        "manifest",
        1,
        When::Close,
        "the frames' hashes for the manifest, read in the close",
    ),
    (
        "operator_frames.rs",
        "push",
        1,
        When::Elsewhere,
        "the ring's synchronous removal, taken only by a ring made without the archive writer",
    ),
    (
        "input_log_next.rs",
        "create_later",
        2,
        When::Start,
        "the evidence of the records before a state inside a file, written to the new log's and synced before it is begun",
    ),
    (
        "input_log_state_file.rs",
        "keep_two",
        1,
        When::Helper,
        "a state inside a file that two newer have replaced, removed on the state's own thread",
    ),
    (
        "input_log_state_file.rs",
        "write",
        1,
        When::Helper,
        "the evidence behind a state inside a file, synced on the state's own thread before the state has its name",
    ),
];

/// The text of a line that reaches a file.
const CALLS: &[&str] = &[
    "fs::",
    "OpenOptions::new",
    "File::open",
    "File::create",
    ".sync_all(",
    ".sync_data(",
    "write_new(",
    "create_dir",
    "remove_file(",
    "rename(",
    "oa_sealed::open",
    "oa_sealed::refuse",
    "oa_sealed::Sealed",
    "read_guarded(",
    "hash_guarded(",
    "open_log(",
    "files_of(",
    ".write_all(",
    "read_to_string(",
    "read_to_end(",
    "try_exists(",
    "writeln!(file",
    "writeln!(evidence",
];

const FILES: [&str; 12] = [
    "operator.rs",
    "operator_sectors.rs",
    "operator_terminal.rs",
    "operator_frames.rs",
    "operator_journal.rs",
    "archive_writer.rs",
    "input_log_file.rs",
    "input_log_identity.rs",
    "input_log_next.rs",
    "input_log_state_file.rs",
    "log_stop.rs",
    "signin.rs",
];

fn found() -> BTreeMap<(String, String), usize> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    for file in FILES {
        let text = text_of(&root.join(file));
        let mut function = String::from("(module)");
        for line in live_lines(&text) {
            let words: Vec<&str> = line
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .collect();
            if let Some(at) = words.iter().position(|w| *w == "fn") {
                if let Some(name) = words[at + 1..].iter().find(|w| !w.is_empty()) {
                    function = (*name).to_owned();
                }
            }
            if line.trim_start().starts_with("use ") {
                continue;
            }
            if CALLS.iter().any(|call| line.contains(call)) {
                *found
                    .entry((file.to_owned(), function.clone()))
                    .or_default() += 1;
            }
        }
    }
    found
}

// Derivation: the result of a session's close is not dropped on any of the four error exits (the
// script's result and inventory, the device's operation and inventory): each adds it to the error
// the session ends with, which stays first.
// REQ: OA-REG-116
#[test]
fn no_error_exit_drops_the_result_of_its_close() {
    let text = text_of(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("operator.rs"),
    );
    assert!(!text.contains("let _ = close_session("));
    // The close of an error keeps the log's error and the records' both.
    assert!(text.contains("all_errors([logged, records])"));
    assert_eq!(
        text.matches("session::close_on_error(runner, error)")
            .count(),
        4
    );
}

// Derivation: the lines that reach a file in the files the loop thread runs are those named in
// ALLOWED, with their counts, and none is of the loop's own time. A new line, in a function that
// has none or a second in one that has one, fails until it is read and named.
// REQ: OA-REG-116
#[test]
fn every_file_call_the_loop_thread_can_reach_is_named_and_none_is_made_while_it_runs() {
    let found = found();
    let named: BTreeMap<(String, String), usize> = ALLOWED
        .iter()
        .map(|(file, function, count, _, _)| (((*file).to_owned(), (*function).to_owned()), *count))
        .collect();
    let report: Vec<String> = found
        .iter()
        .map(|((file, function), count)| format!("(\"{file}\", \"{function}\", {count}),"))
        .collect();
    assert_eq!(found, named, "found:\n{}", report.join("\n"));
    for (file, function, _, when, why) in ALLOWED {
        assert!(!why.is_empty(), "{file} {function}: no reason");
        // Every part there is named, and the loop's own time is not one of them.
        match when {
            When::Start | When::Close | When::Writer | When::Helper | When::Elsewhere => {}
        }
    }
}

/// The text of the function `name` of operator.rs, from its first line to the next function of the
/// first column.
fn function_text(name: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let text = text_of(&root.join("operator.rs"));
    let start = text
        .find(&format!("\npub fn {name}("))
        .unwrap_or_else(|| panic!("{name}"));
    let rest = &text[start + 1..];
    let end = rest[1..].find("\npub fn ").map_or(rest.len(), |at| at + 1);
    rest[..end].to_owned()
}

// Derivation: the device session is the one session that has a controller in front of it, and the
// one start it goes through is told so there (`defer_entries`) and is given a log, the named one
// or the fixed name in its output directory; a script session is told it does not defer. A change
// of either fails until it is read.
// REQ: OA-REG-116
#[test]
fn the_device_session_defers_its_entries_and_always_has_a_log_and_a_script_does_not_defer() {
    let device = function_text("run_device_session");
    assert!(device.contains("defer_entries: true"));
    assert!(device.contains("Some(&log_path)"));
    // The fixed name is the live log's, or the training log's name when the session trains.
    assert!(device.contains("DEVICE_LOG_FILE"));
    assert!(device.contains("output.join(default_log)"));
    assert!(!device.contains("defer_entries: false"));
    let script = function_text("run_script_session_with_files");
    assert!(script.contains("defer_entries: false"));
    assert!(!script.contains("defer_entries: true"));
    // A script waits for room in the archive writer's queue and loses no frame file to speed; the
    // device session never waits for it.
    assert!(script.contains("runner.archive.set_unpaced()"));
    assert!(!device.contains("set_unpaced"));
}
