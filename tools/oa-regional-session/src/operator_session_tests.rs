//! What a console session records of itself on its entry chain: its start, its end and its terminal,
//! read back from the chain a real session wrote and from the chain its log replays to.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::log_limit_tests::run_line;
use super::loop_tests::runner_with;
use super::session::{close_on_error, Given, QUIT_ENTERED};
use super::terminal_tests::Console;
use super::*;
use oa_audit_core::{Action as Audited, CONSOLE_PRINCIPAL};
use oa_audit_log::shell::test_hooks;

#[path = "operator_package_approval_tests.rs"]
mod package_approval_tests;

/// The session records of the chain `path`: the target, the principal and the details of each, and
/// whether the last record of the chain is one of them.
pub(super) struct Told {
    pub(super) records: Vec<(String, u64, String)>,
    last: bool,
}

impl Told {
    pub(super) fn of(path: &Path) -> Self {
        let mut told = Self {
            records: Vec::new(),
            last: false,
        };
        crate::entry_audit::walk_chain(path, oa_audit_core::genesis(), &mut |record| {
            let event = record.event;
            told.last = event.action == Audited::SessionChange;
            if told.last {
                let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
                told.records.push((
                    text(&event.target[..usize::from(event.target_len)]),
                    event.principal,
                    text(&event.details[..usize::from(event.details_len)]),
                ));
            }
        })
        .unwrap();
        told
    }

    pub(super) fn targets(&self) -> Vec<&str> {
        self.records.iter().map(|(t, _, _)| t.as_str()).collect()
    }

    /// The value of `field` in record `at`.
    pub(super) fn field(&self, at: usize, field: &str) -> &str {
        let details = &self.records[at].2;
        let mut lines = details.lines().filter_map(|line| line.split_once('\t'));
        lines.find(|(name, _)| *name == field).expect(field).1
    }
}

/// Replays `log` into a chain of its own beside `output` and gives its bytes.
pub(super) fn replayed_chain(log: &Path, output: &Path) -> Vec<u8> {
    let dir = output.join("replay");
    fs::create_dir(&dir).unwrap();
    let mut side = InputSide::in_dir(&dir);
    side.entry_audit_path = Some(dir.join(ENTRY_AUDIT_FILE));
    let source = crate::cli::ModelSource::Synthetic;
    let mut runtime = replay_runtime(&source, None, Loaded::default()).unwrap();
    let log = oa_sealed::read(log).unwrap();
    crate::input_log::replay_log_with(&mut runtime, &mut side, &log).unwrap();
    oa_sealed::read(dir.join(ENTRY_AUDIT_FILE)).unwrap()
}

pub(super) fn remove(output: &Path, log: &Path) {
    let _ = fs::remove_file(crate::input_log_file::evidence_path(log));
    let _ = fs::remove_file(log);
    let _ = fs::remove_dir_all(output);
}

// Derivation: a session of its own chain: started, made unit 1's by ACTOR, left with it set, come back to with
// nobody set, and ended by QUIT. The chain alone tells it, in that order, with the start first and
// the end last, and the log replays to the chain, byte for byte. That the start's user is the one
// the system gives is `tests/entry_chain_start.rs`'s.
// REQ: OA-AUDIT-019, OA-REG-116
#[test]
fn a_session_tells_its_start_its_terminal_and_its_end_and_its_log_replays_to_the_same_chain() {
    let mut console = Console::new("told");
    run_line(&mut console.runner, "PO_REQUEST 2");
    run_line(&mut console.runner, "NEXT");
    assert!(console.pass(false).unwrap());
    assert!(console.pass(false).unwrap());
    assert!(console.pass(true).unwrap());
    let stamp = clock_stamp(Instant::now()).unwrap();
    assert!(console.runner.action(Action::Quit, stamp).unwrap());
    console.runner.finish_log().unwrap();

    let chain = console.output.join(ENTRY_AUDIT_FILE);
    let told = Told::of(&chain);
    assert_eq!(
        told.targets(),
        [
            "SESSION START",
            "POSITION SELECTED",
            "TERMINAL AWAY",
            "TERMINAL BACK",
            "SESSION END"
        ]
    );
    assert!(told.last, "the end is the last record");
    let principals: Vec<u64> = told.records.iter().map(|(_, p, _)| *p).collect();
    let started_by = oa_audit_log::offline::OsUser::of_this_process().principal();
    assert_eq!(
        principals,
        [started_by, 1, 1, CONSOLE_PRINCIPAL, CONSOLE_PRINCIPAL]
    );
    assert_eq!(told.field(1, "from"), "none set");
    assert_eq!(told.field(2, "position"), "unit 1");
    assert_eq!(told.field(2, "signed_in"), "no sign-in in this session");
    assert_eq!(told.field(3, "position"), "none set");
    assert_eq!(told.field(4, "reason"), QUIT_ENTERED);
    // What depends on how fast the session ran has the width of any `u64`.
    assert_eq!(told.field(2, "commands_dropped"), "0".repeat(20));
    for (at, field) in [(3, "away_ns"), (0, "wall_ms"), (4, "monotonic_ns")] {
        assert_eq!(told.field(at, field).len(), 20, "{field}");
    }
    assert_eq!(
        crate::runtime::regional_entries_unrecorded(&console.runner.runtime),
        0
    );
    assert_eq!(
        replayed_chain(&console.log, &console.output),
        oa_sealed::read(&chain).unwrap()
    );
    console.remove();
}

// Derivation: a session's journal has a row of every count from its first frame, and another at its
// close. A refused entry between them is in the close row.
// REQ: OA-REG-163
#[test]
fn the_console_writes_the_counts_at_the_start_and_at_the_close() {
    let mut console = Console::new("counts");
    run_line(&mut console.runner, "ENTER");
    console
        .runner
        .record_end(Instant::now() + std::time::Duration::from_secs(5));
    let journal = operator_journal_bytes(&console.runner.journal).to_vec();
    let journal = String::from_utf8(journal).unwrap();
    let mut rows = journal.lines().filter(|row| row.starts_with("COUNTS\t"));
    let (first, last) = (rows.next().unwrap(), rows.next_back().unwrap());
    for row in [first, last] {
        assert_eq!(row.matches('=').count(), crate::field_counts::NAMES.len());
    }
    assert!(first.contains("\tconsole.entries_refused=0\t"), "{first}");
    assert!(last.contains("\tconsole.entries_refused=1\t"), "{last}");
    let _ = console.runner.finish_log();
    console.remove();
}

// Derivation: an error ends the session (here the idle limit's). Its chain says so, by the console
// and not by the position that was set, in the close that every error makes. A session that is only dropped, as by a crash,
// leaves a start and no end.
// REQ: OA-AUDIT-019
#[test]
fn an_error_is_the_reason_of_the_end_and_a_session_that_never_closed_has_none() {
    let log = std::env::temp_dir().join(format!("oa-session-error-{}.oalog", std::process::id()));
    for closed in [true, false] {
        let (runner, output) = runner_with(&format!("session-error-{closed}"), &log, 20, true);
        if closed {
            let said = close_on_error(runner, "native console idle limit reached".into());
            assert_eq!(said, "native console idle limit reached");
        } else {
            drop(runner);
        }
        let told = Told::of(&output.join(ENTRY_AUDIT_FILE));
        if closed {
            let targets = ["SESSION START", "POSITION SELECTED", "SESSION END"];
            assert_eq!(told.targets(), targets);
            assert_eq!(told.records[2].1, CONSOLE_PRINCIPAL, "nobody ended it");
            assert_eq!(told.field(2, "position"), "unit 1");
            assert_eq!(told.field(2, "reason"), "native console idle limit reached");
        } else {
            assert_eq!(told.targets(), ["SESSION START", "POSITION SELECTED"]);
        }
        remove(&output, &log);
    }
}

// Derivation: the chain takes no record at the close (its file is not the one the session left). The
// close goes on, writes the journal, and the journal says the end is not recorded.
// REQ: OA-AUDIT-019, OA-REG-116
#[test]
fn an_end_the_chain_does_not_take_is_told_and_the_close_goes_on() {
    let log = std::env::temp_dir().join(format!("oa-session-lost-{}.oalog", std::process::id()));
    for defer in [true, false] {
        let (runner, output) = runner_with(&format!("session-lost-{defer}"), &log, 20, defer);
        let chain = output.join(ENTRY_AUDIT_FILE);
        fs::remove_file(&chain).unwrap();
        fs::create_dir(&chain).unwrap();
        let runner = close_session(runner, None).0.expect("the close finished");
        let journal = String::from_utf8_lossy(operator_journal_bytes(&runner.journal)).into_owned();
        assert!(
            journal.contains("SESSION_END_NOT_RECORDED\t"),
            "deferred {defer}: {journal}"
        );
        assert!(output.join("operator.tsv").exists());
        remove(&output, &log);
    }
}

// Derivation: a run an error ends says the error, and one with no chain records nothing.
// REQ: OA-AUDIT-019
#[test]
fn a_run_that_an_error_ends_gives_it_as_the_reason() {
    let dir = std::env::temp_dir().join(format!("oa-session-run-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let chain = dir.join(ENTRY_AUDIT_FILE);
    let model = crate::cli::ModelSource::Synthetic;
    let mut runtime = replay_runtime(&model, None, Loaded::default()).unwrap();
    let error = "the frame could not be drawn".to_owned();
    crate::session_change::end_run(&mut runtime, None, 5, Some(&error));
    assert!(!chain.exists(), "no chain, no record");
    start_entry_audit_at(&mut runtime, None, &chain).unwrap();
    crate::session_change::end_run(&mut runtime, None, 5, Some(&error));
    let told = Told::of(&chain);
    assert_eq!(told.targets(), ["SESSION END"]);
    assert_eq!(told.field(0, "reason"), error);
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the chain beside a log goes on with a whole record of a later program (its action
// changed and its hash made again). The replay that looks for what became of the log's entries is
// told so, and does not take the chain to end there.
// REQ: OA-AUDIT-019
#[test]
fn a_chain_that_goes_on_with_a_later_programs_record_is_refused_by_name() {
    let dir = std::env::temp_dir().join(format!("oa-session-later-{}", std::process::id()));
    start(&dir, None, Loaded::default()).unwrap();
    let chain = dir.join(ENTRY_AUDIT_FILE);
    let mut bytes = oa_sealed::read(&chain).unwrap();
    // The domain (18), the version, the sequence, the time, the principal and the role are before
    // the action; the digest and the length (36) end the record.
    let (action, end) = (18 + 1 + 8 + 8 + 8 + 1, bytes.len() - 36);
    assert_eq!(bytes[action], Audited::SessionChange as u8);
    bytes[action] = 200;
    let digest = oa_sha256::sha256(&bytes[..end]);
    bytes[end..end + 32].copy_from_slice(&digest);
    fs::write(&chain, &bytes).unwrap();
    let walked =
        crate::entry_audit::walk_chain(&chain, oa_audit_core::genesis(), &mut |_| {}).unwrap_err();
    assert!(walked.contains("(action 200)"), "{walked}");
    let _ = fs::remove_dir_all(dir);
}

/// Starts a console on the synthetic model in `output` with `loaded`.
fn start(output: &Path, holds: Option<oa_hold::Config>, loaded: Loaded<'_>) -> Result<(), String> {
    let _ = fs::remove_dir_all(output);
    let model = crate::cli::ModelSource::Synthetic;
    init_runner_with_holds(output, &model, Vec::new(), None, holds, loaded).map(|_| ())
}

// Derivation: what a session was started on is read from its chain: each thing given by its digest
// or its values, and each thing not given as not given.
// REQ: OA-AUDIT-019
#[test]
fn the_start_says_what_was_given_and_what_was_not() {
    let dir = std::env::temp_dir().join(format!("oa-session-start-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    };
    let codes = write("codes", "RANGE 4001 4002\n");
    let controllers = write("controllers", "controller ALPHA\ncontroller BRAVO\n");
    let files = ConsoleFiles {
        code_bank: Some(&codes),
        controllers: Some(&controllers),
        weather: Some((
            &dir,
            crate::weather::WeatherSetup::new(oa_wx::Mode::EnRoute),
        )),
        power_status: Some(&dir),
        ..ConsoleFiles::default()
    };
    let bank = load_code_bank(files.code_bank).unwrap();
    let signin = load_signin(&files).unwrap();
    let started = StartInput {
        sha256: [7; 32],
        batches: Vec::new(),
        set_aside: SetAsideRows::default(),
        trainer: None,
    };
    let holds = oa_hold::Config {
        efc_warn_ns: 60_000_000_000,
        max_efc_ahead_ns: 7_200_000_000_000,
    };
    let all = Loaded {
        code_bank: bank.as_ref(),
        signin: signin.as_ref(),
        given: Given::of(&files, &started, Some(120)),
        ..Loaded::default()
    };
    let (with, without) = (dir.join("with"), dir.join("without"));
    start(&with, Some(holds), all).unwrap();
    let no_sign_in = ConsoleFiles {
        no_sign_in: true,
        ..ConsoleFiles::default()
    };
    let nothing = Loaded {
        given: Given::of(&no_sign_in, &started, None),
        ..Loaded::default()
    };
    start(&without, None, nothing).unwrap();
    let (with, without) = (
        Told::of(&with.join(ENTRY_AUDIT_FILE)),
        Told::of(&without.join(ENTRY_AUDIT_FILE)),
    );
    for (field, given, not_given) in [
        (
            "model",
            "SYNTHETIC MODEL, no issue record",
            "SYNTHETIC MODEL, no issue record",
        ),
        ("input_sha256", &"07".repeat(32), &"07".repeat(32)),
        ("training", "off", "off"),
        ("terrain_warning", "off", "off"),
        ("input_log", "off", "off"),
        ("idle_limit", "120 s", "none"),
        ("power_status", "the directory given", "not read"),
        (
            "code_bank",
            &oa_sha256::to_hex(&bank.as_ref().unwrap().sha256()),
            "none",
        ),
        ("sector_config", "none", "none"),
    ] {
        assert_eq!(with.field(0, field), given, "{field}");
        assert_eq!(without.field(0, field), not_given, "{field}");
    }
    for (field, part, not_given) in [
        ("weather", "EnRoute", "none"),
        ("hold_limits", "efc_warn_ns: 60000000000", "none"),
        (
            "controllers",
            " an entry needs a controller signed in",
            "none, no sign-in, by --no-sign-in",
        ),
    ] {
        assert!(with.field(0, field).contains(part), "{field}");
        assert_eq!(without.field(0, field), not_given, "{field}");
    }
    let _ = fs::remove_dir_all(dir);
}

// Derivation: a live session at a display is started with the registry or with the option that says
// it goes without, and with one of them only. A training session needs neither. The refusal is ahead
// of everything the start reads: a start that is taken here fails at the first file it opens.
// REQ: OA-FLT-066
#[test]
fn a_live_session_at_a_display_starts_with_a_registry_or_says_it_goes_without() {
    let device = NativeConsoleConfig {
        drm: "/dev/null",
        tty: "/dev/null",
        connector: 0,
        input_device: "/dev/null",
        idle_limit_seconds: 60,
    };
    let absent = Path::new("/nonexistent/oa-sign-in");
    let output = std::env::temp_dir().join("oa-sign-in-refused");
    let model = crate::cli::ModelSource::Synthetic;
    for (controllers, no_sign_in, training, refused) in [
        (
            false,
            false,
            false,
            Some("a live session needs --controllers FILE"),
        ),
        (
            true,
            true,
            false,
            Some("--controllers and --no-sign-in were both given"),
        ),
        (true, false, false, None),
        (false, true, false, None),
        // The training session is past this and refused for the live input it was given.
        (false, false, true, Some("TRAINING REFUSES LIVE INPUT")),
    ] {
        let files = ConsoleFiles {
            controllers: controllers.then_some(absent),
            no_sign_in,
            training: training.then_some(absent),
            ..ConsoleFiles::default()
        };
        let error = run_device_session(absent, &output, &model, &device, None, None, &files);
        let error = error.unwrap_err();
        let expected = refused.unwrap_or("guarded input");
        assert!(error.starts_with(expected), "{expected}: {error}");
    }
    assert!(!output.exists(), "nothing started");
}

// Derivation: the chain cannot be written when the session starts (its first write fails), so its
// start is not on it: the session does not start, and the reason names the record.
// REQ: OA-AUDIT-019
#[test]
fn a_session_whose_start_cannot_be_recorded_does_not_start() {
    let output = std::env::temp_dir().join(format!("oa-session-nostart-{}", std::process::id()));
    let chain = output.join(ENTRY_AUDIT_FILE);
    test_hooks::set(
        &chain,
        std::sync::Arc::new(|_| Err(std::io::Error::other("refused by the test"))),
    );
    let error = start(&output, None, Loaded::default()).unwrap_err();
    test_hooks::clear(&chain);
    assert!(
        error.starts_with(crate::session_change::START_NOT_RECORDED),
        "{error}"
    );
    let _ = fs::remove_dir_all(output);
}

// Derivation: the clock readings of two sessions differ in their number of digits (1 and 1 against
// the 19 and 20 of the largest). Two starts on the same input with such readings leave logs of the
// same size and chains of the same size, and the chain still says each reading.
// REQ: OA-AUDIT-019
#[test]
fn the_size_of_a_record_does_not_depend_on_the_clock() {
    let dir = std::env::temp_dir().join(format!("oa-session-size-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let mut sizes = Vec::new();
    for (run, wall_ms, monotonic_ns) in [(1, 1, 2), (2, i64::MAX, u64::MAX)] {
        let stamp = crate::entry_audit::Stamp {
            wall_ms,
            monotonic_ns,
        };
        let path = dir.join(format!("{run}.oalog"));
        let chain = dir.join(format!("{run}.audit"));
        let model = crate::cli::ModelSource::Synthetic;
        let mut runtime = replay_runtime(&model, None, Loaded::default()).unwrap();
        let adaptation = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&path, adaptation).unwrap();
        start_entry_audit_at(&mut runtime, Some(&mut log), &chain).unwrap();
        let user = oa_audit_log::offline::OsUser::of_this_process();
        let start = crate::session_change::SessionChange::start(
            &runtime,
            user,
            5,
            stamp,
            "input_log\ton\n",
        );
        crate::session_change::record_session_change(&mut runtime, Some(&mut log), start).unwrap();
        log.finish();
        let chain = oa_sealed::read(&chain).unwrap();
        let said = format!("wall_ms\t{wall_ms:020}\nmonotonic_ns\t{monotonic_ns:020}\n");
        assert!(String::from_utf8_lossy(&chain).contains(&said));
        sizes.push((oa_sealed::read(&path).unwrap().len(), chain.len()));
    }
    assert_eq!(sizes[0], sizes[1], "the log and the chain");
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the chain's file is made a directory, so the record of the second ACTOR is lost: the
// line is on the next frame. AUDIT_ACK with the chain still broken is a second loss and is refused.
// With the file back it is taken and recorded with the count of two, and the next frame has no line.
// One more loss brings the line back with all three. With nothing lost there is nothing to acknowledge.
// REQ: OA-AUDIT-021, OA-AUDIT-018
#[test]
fn a_lost_record_is_acknowledged_until_the_next_one() {
    let log = std::env::temp_dir().join(format!("oa-session-ack-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("session-ack", &log, 20, false);
    let chain = output.join(ENTRY_AUDIT_FILE);
    let kept = output.join("kept");
    let broken = |broken: bool| {
        if broken {
            fs::rename(&chain, &kept).unwrap();
            fs::create_dir(&chain).unwrap();
        } else {
            fs::remove_dir(&chain).unwrap();
            fs::rename(&kept, &chain).unwrap();
        }
    };
    let line = |runner: &SessionRunner| {
        crate::runtime::regional_text_rows_for_test(&runner.runtime)
            .into_iter()
            .find_map(|row| {
                let at = row.find("ENTRY NOT AUDITED ")?;
                row[at..].split(' ').nth(3)?.parse::<u64>().ok()
            })
    };
    let refused = |runner: &SessionRunner| {
        let journal = operator_journal_bytes(&runner.journal);
        String::from_utf8_lossy(journal)
            .lines()
            .filter(|row| row.starts_with("REFUSAL\t") && row.contains("\tAUDIT_ACK"))
            .count()
    };
    run_line(&mut runner, "AUDIT_ACK");
    assert_eq!(refused(&runner), 1, "nothing is lost");
    broken(true);
    run_line(&mut runner, "ACTOR 2");
    run_line(&mut runner, "NEXT");
    assert_eq!(line(&runner), Some(1));
    run_line(&mut runner, "AUDIT_ACK");
    assert_eq!(refused(&runner), 2, "the chain did not take it");
    broken(false);
    let missing = crate::runtime::regional_entries_unrecorded(&runner.runtime);
    run_line(&mut runner, "AUDIT_ACK");
    run_line(&mut runner, "NEXT");
    assert_eq!(line(&runner), None);
    broken(true);
    run_line(&mut runner, "ACTOR 1");
    run_line(&mut runner, "NEXT");
    assert_eq!(line(&runner), Some(missing + 1));
    broken(false);
    runner.finish_log().unwrap();
    let told = Told::of(&chain);
    let at = told
        .targets()
        .iter()
        .position(|t| *t == "LOSS ACKNOWLEDGED");
    let at = at.expect("it is on the chain");
    assert_eq!(told.records[at].1, 2);
    assert_eq!(told.field(at, "not_audited"), missing.to_string());
    remove(&output, &log);
}
