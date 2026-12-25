//! The console takes control lines up to `MAX_CONTROL_ACTION_BYTES`; the input log refuses
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! console text over its own bound. This shows, through the real operated session with an input
//! log, what each kind of line does at 128, 129 and 1,024 bytes (OA-REG-078).

use super::begin::console_log;
use super::*;
use crate::session_rules::PRESENT;

#[path = "operator_probe_rule_tests.rs"]
mod probe_rule;

/// The synthetic session with a new input log at `log`, advanced five frames.
fn logged_runner(name: &str, log: &Path) -> (SessionRunner, PathBuf) {
    logged_runner_with(name, log, false)
}

/// The facility preset that lets the session accept a control command.
const ACCEPTING_PRESET: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=120000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=60000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";

/// A runtime on the synthetic model that takes the facility preset above, as the live run and
/// the replay both build it.
pub(super) fn accepting_runtime() -> crate::runtime::RegionalRuntime {
    runtime_on(ACCEPTING_PRESET)
}

/// As [`accepting_runtime`], on another preset of the same facility.
pub(super) fn runtime_on(preset: &str) -> crate::runtime::RegionalRuntime {
    let (model, model_sha, _) = load_model(&crate::cli::ModelSource::Synthetic).unwrap();
    crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
        model,
        model_sha,
        *b"ZAU1",
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        crate::runtime::OPERATOR_REGIONAL_RUN_PROFILE,
        preset.as_bytes(),
    )
    .unwrap()
}

/// As [`logged_runner`]; with `accepting` the runtime takes the preset and a logged entry audit registry
/// with principals 1 and 51 (operate) and 53 (configure), so a control command can be accepted.
pub(super) fn logged_runner_with(
    name: &str,
    log: &Path,
    accepting: bool,
) -> (SessionRunner, PathBuf) {
    logged_runner_sync(name, log, accepting, true)
}

/// As [`logged_runner_with`]; with `beside` false the audit sync is left to the writer thread, as
/// a session's is.
pub(super) fn logged_runner_sync(
    name: &str,
    log: &Path,
    accepting: bool,
    beside: bool,
) -> (SessionRunner, PathBuf) {
    logged_runner_after(name, log, accepting, beside, 5)
}

/// As [`logged_runner_sync`], with `nexts` frames stepped before it is handed over: the recording
/// holds four, so a runner given none has all of them to come.
pub(super) fn logged_runner_after(
    name: &str,
    log: &Path,
    accepting: bool,
    beside: bool,
    nexts: usize,
) -> (SessionRunner, PathBuf) {
    let source = String::from_utf8(
        oa_sealed::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap(),
    )
    .unwrap();
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| {
            line.split('\t')
                .nth(1)
                .and_then(|ns| ns.parse::<u64>().ok())
                .is_none_or(|ns| ns <= 5_000_000_000)
        })
        .map(|line| format!("{line}\n"))
        .collect();
    let output = std::env::temp_dir().join(format!("oa-log-limit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(log));
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (mut runner, _, _) = init_runner(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(log),
    )
    .unwrap();
    if accepting {
        accept_controls(&mut runner, log);
    }
    // The records and digests of two runs are compared, whatever the load of the machine was in each.
    runner.frame_time_ns = Some(1_000_000);
    // The audit sync is run in the step, so a command's row is its result at once and the records
    // and digests the tests count do not depend on the speed of the disk (OA-REG-097).
    if beside {
        runner.log.as_mut().unwrap().sync_beside_step();
    }
    for _ in 0..nexts {
        run_line(&mut runner, "NEXT");
    }
    (runner, output)
}

/// Gives `runner` the runtime that takes a control command and the registry of who may give one,
/// which goes through the log, as the console's own does, so a replay takes it from the log. The
/// session starts again on it: a new log at `path`, and a chain with nothing on it yet.
pub(super) fn accept_controls(runner: &mut SessionRunner, path: &Path) {
    let _ = runner.log.take().unwrap().finish();
    let audit = runner.output.join(ENTRY_AUDIT_FILE);
    let evidence = crate::input_log_file::evidence_path(path);
    // The durable line says that a log was closed, and the new one is not.
    let durable = crate::input_log_file::durable_path(path);
    for file in [path, &evidence, &durable, &audit] {
        fs::remove_file(file).unwrap();
    }
    runner.runtime = accepting_runtime();
    let model_sha = regional_adaptation_sha256(&runner.runtime);
    let mut log = console_log(path, model_sha, false).unwrap();
    crate::input_log_audit::start(&mut log, &mut runner.runtime).unwrap();
    log.side_mut().entry_audit_path = Some(audit);
    let registry =
        b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n52\tmonitor\n53\tconfigure\n";
    let registry = LogInput::SetAudit {
        registry: registry.to_vec(),
    };
    log.apply_strict(&mut runner.runtime, &registry).unwrap();
    runner.log = Some(log);
}

pub(super) fn run_line(runner: &mut SessionRunner, line: &str) {
    let action = parse_action(line).unwrap();
    assert!(!runner.action(action, stamp_at(0)).unwrap());
}

fn stamp_at(monotonic_us: u64) -> ClockStamp {
    ClockStamp {
        wall_ms: 1_000,
        monotonic_ns: monotonic_us * 1000,
    }
}

/// `head` (the verb) then white space, then `tail`, exactly `size` bytes long.
pub(super) fn padded(head: &str, tail: &str, size: usize) -> String {
    let line = format!("{head}{}{tail}", " ".repeat(size - head.len() - tail.len()));
    assert_eq!(line.len(), size);
    line
}

pub(super) const SQUARE: &str = "40.0,-88.0/42.0,-88.0/42.0,-86.0/40.0,-86.0";

fn control_lines() -> Vec<(&'static str, String, String)> {
    vec![
        (
            "CA_GROUP",
            "CA_GROUP".into(),
            "1 operate 60 ABC101,ABC102 EXERCISE".into(),
        ),
        (
            "CA_INHIBIT",
            "CA_INHIBIT".into(),
            format!("1 operate 60 0 60000 {SQUARE} EXERCISE"),
        ),
        (
            "CA_REMOVE",
            "CA_REMOVE".into(),
            "1 operate group 1 EXERCISE".into(),
        ),
    ]
}

// Derivation: each of the three control verbs is padded with white space after the verb to 128,
// 129 and 1,024 bytes and typed into a session writing an input log. The console takes all
// three sizes. The command reaches the log as a structured alert-control record (principal,
// time, reason of at most 32 bytes, request), never as console text, so the log's 128-byte
// console bound does not see it; only the overlay text the console shows (cut to 128 characters)
// is console text. The log therefore holds, per line, one alert-control
// record and one console record (18 of the 54 records measured; the rest are the audit start and
// the five cutoffs), and does not stop, and the
// replay equals the live evidence. The stock facility policy refuses all three verbs with its reason;
// a refused command is logged exactly as an accepted one (the record is made before the decision).
// Each entry also has its request on the log, one record before what it does (OA-DIF-010).
// REQ: OA-REG-078
#[test]
fn a_control_line_of_128_129_and_1024_bytes_is_logged_and_replays_to_the_same_evidence() {
    let log = std::env::temp_dir().join(format!("oa-log-limit-all-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner("all", &log);
    let mut typed = 0;
    for (verb, head, tail) in control_lines() {
        for size in [128, 129, 1024] {
            let line = padded(&head, &tail, size);
            assert_eq!(action_limit(&line), MAX_CONTROL_ACTION_BYTES, "{verb}");
            run_line(&mut runner, &line);
            typed += 1;
            let rows = journal_rows(&runner, "CA_CONTROL");
            assert_eq!(
                rows.len(),
                typed,
                "{verb} {size}: the console took the line"
            );
        }
    }
    let summary = runner.log.take().unwrap().finish();
    assert_eq!(summary.stop, None, "the log did not stop");
    assert_eq!(summary.unlogged, 0);
    // 54 before the request record: the 14 more are the request of each of the 9 control lines and of
    // the 5 NEXT that advance the session first; the 4 more are the display's report of each frame
    // those that took a step put on the screen; the last 3 are the rule its entry records follow, the
    // rules of its traffic, which every live log names at its start, and the start of the session.
    assert_eq!(summary.records, 75);
    let replayed = replay_input_log(
        &log,
        &crate::cli::ModelSource::Synthetic,
        Some(&crate::input_log_file::evidence_path(&log)),
    );
    assert_eq!(
        first_line(replayed),
        Ok(format!(
            "replay matches live evidence: {} records",
            summary.records
        ))
    );
    let _ = fs::remove_dir_all(output);
}

/// The first line of a report. The session was not closed, so the lines after it name the files of a
/// close that are not beside its log.
pub(super) fn first_line(report: Result<String, String>) -> Result<String, String> {
    report.map(|text| text.lines().next().unwrap_or_default().to_owned())
}

// Derivation: with the facility preset and an audit chain, principal 1 (operate) suppresses the
// pair ABC101,ABC102 for 60 s (a line of 128 bytes), principal 53 (configure) inhibits the square
// (129 bytes) and removes group 1 (1,024 bytes), each padded with white space after the verb; the
// console journal says ACCEPTED for each, so an accepted command is logged in a record of its own
// as the refused ones are. The log does not
// stop, and a replay on a runtime built the same way equals the live evidence.
// REQ: OA-REG-078
#[test]
fn an_accepted_control_line_of_128_129_and_1024_bytes_is_logged_and_replays_to_the_same_evidence() {
    let log = std::env::temp_dir().join(format!("oa-log-limit-ok-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("ok", &log, true);
    let accepted = [
        (
            "CA_GROUP",
            "1 operate 60 ABC101,ABC102 EXERCISE".to_owned(),
            128,
        ),
        (
            "CA_INHIBIT",
            format!("53 configure 60 0 60000 {SQUARE} EXERCISE"),
            129,
        ),
        (
            "CA_REMOVE",
            "53 configure group 1 EXERCISE".to_owned(),
            1024,
        ),
    ];
    for (n, (verb, tail, size)) in accepted.into_iter().enumerate() {
        let line = padded(verb, &tail, size);
        run_line(&mut runner, &line);
        let rows = journal_rows(&runner, "CA_CONTROL");
        assert_eq!(rows.len(), n + 1);
        let outcome = rows.last().unwrap().rsplit('\t').next().unwrap().to_owned();
        assert!(outcome.contains(" ACCEPTED "), "{size}: {outcome}");
    }
    let summary = runner.log.take().unwrap().finish();
    assert_eq!(summary.stop, None, "the log did not stop");
    assert_eq!(summary.unlogged, 0);
    let replayed = crate::cli::replay_runtime_log(
        accepting_runtime(),
        &log,
        &crate::cli::MsawSource::Disabled,
        Some(&crate::input_log_file::evidence_path(&log)),
    );
    // This preset has a 5,556 m minimum, below 5 NM, and the log states no separation settings, so
    // every replay says first that the present rule is used: checked and matching, unchecked, and
    // against evidence this build does not reach, as an earlier build's under this preset may be.
    // It names the present rules, so the area inhibit made in it is no change to tell of.
    let note = crate::cli::SEPARATION_RULE_CHANGED;
    let replayed = replayed.unwrap();
    let said: Vec<&str> = replayed.lines().collect();
    assert_eq!(said.len(), 2, "{replayed}");
    assert_eq!(said[0], note);
    assert_eq!(
        said[1],
        format!("replay matches live evidence: {} records", summary.records)
    );
    let unchecked = crate::cli::replay_runtime_log(
        accepting_runtime(),
        &log,
        &crate::cli::MsawSource::Disabled,
        None,
    )
    .unwrap();
    assert!(unchecked.starts_with(&format!("{note}\n")), "{unchecked}");
    let evidence = crate::input_log_file::evidence_path(&log);
    let recorded = String::from_utf8(oa_sealed::read(&evidence).unwrap()).unwrap();
    fs::write(&evidence, recorded.replacen('\t', "\tX", 1)).unwrap();
    let refused = crate::cli::replay_runtime_log(
        accepting_runtime(),
        &log,
        &crate::cli::MsawSource::Disabled,
        Some(&evidence),
    )
    .unwrap_err();
    assert!(refused.contains("differs"), "{refused}");
    assert!(refused.starts_with(&format!("{note}\n")), "{refused}");
    let _ = fs::remove_dir_all(output);
}

/// How the notice of a log that names no rules begins (OA-REG-136).
const RULE_CHANGED: &str = "CONFLICT ALERT RULE CHANGED: ";

/// How that of the coast rule of an area inhibit begins.
const AREA_CHANGED: &str = "AREA INHIBIT RULE CHANGED: ";

/// A log of a session on `preset`: a registry and an area inhibit when `inhibit`, and the rules
/// `named`, the present ones as a session's start names them. Then what an unchecked replay of it says.
fn replay_said(name: &str, preset: &str, inhibit: bool, named: Option<u16>) -> String {
    let dir = std::env::temp_dir().join(format!("oa-rules-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let log = dir.join("run.oalog");
    let mut runtime = runtime_on(preset);
    let model_sha = crate::runtime::regional_adaptation_sha256(&runtime);
    let mut file = FileLog::create(&log, model_sha).unwrap();
    *file.side_mut() = InputSide::in_dir(&dir);
    match named {
        Some(PRESENT) => crate::input_log_audit::start(&mut file, &mut runtime).unwrap(),
        Some(number) => file
            .apply_strict(&mut runtime, &LogInput::SessionRules { number })
            .map(|_| ())
            .unwrap(),
        None => {}
    }
    if inhibit {
        let registry = b"OACERT-LOCAL-PRINCIPALS-V1\n53\tconfigure\n".to_vec();
        file.apply_strict(&mut runtime, &LogInput::SetAudit { registry })
            .unwrap();
        let command = crate::alert_control::AlertControlCommand {
            principal: 53,
            time_ns: 1_000_000_000,
            reason: "EXERCISE".into(),
            role: None,
            request: crate::alert_control::AlertControlRequest::AreaInhibit {
                vertices: vec![
                    (400_000_000, -880_000_000),
                    (420_000_000, -880_000_000),
                    (420_000_000, -860_000_000),
                    (400_000_000, -860_000_000),
                ],
                alt_low_ft: 0,
                alt_high_ft: 60_000,
                duration_ns: 60_000_000_000,
            },
        };
        file.apply_strict(&mut runtime, &LogInput::AlertControl(command))
            .unwrap();
    }
    assert_eq!(file.finish().stop, None);
    let said = crate::cli::replay_runtime_log(
        runtime_on(preset),
        &log,
        &crate::cli::MsawSource::Disabled,
        None,
    )
    .unwrap();
    let _ = fs::remove_dir_all(&dir);
    said
}

// Derivation: the rules before 1 took the vertical minimum, and the place an area inhibit was looked
// up at, at the midpoint alone. With one vertical minimum everywhere and no area inhibit the two
// rules give the same alerts, so nothing is said. With a second vertical minimum, or with an area
// inhibit made in the log, a log that names no rules is said to be replayed under others; one whose
// session named them is not. The rules before 2 probed at 1,000 ft, so any minimum over it is said
// too, also where it is the only one. The rules before 7 took the minima of where a pair is, so any two
// that differ are said, the horizontal ones too, and hid other alerts of coasting tracks under an area
// inhibit, so one is said again for that. 9,260 m is 5 NM, so the 3 NM notice has no part in it.
// REQ: OA-REG-136, OA-CA-008, OA-CA-035
#[test]
fn a_replay_says_the_conflict_alert_rule_changed_only_when_it_can_have_mattered() {
    let one = ACCEPTING_PRESET.replace(",5556,1000", ",9260,1000");
    let upper = "volume=box,-900000000,900000000,-1800000000,1800000000,41300,60000,9260,";
    let two = format!("{one}{upper}2000\n");
    let same = format!("{one}{upper}1000\n");
    let wide = format!("{one}{}1000\n", upper.replace("9260", "12000"));
    let high = ACCEPTING_PRESET.replace(",5556,1000", ",9260,2000");
    let none: &[&str] = &[];
    for (name, preset, inhibit, named, expected) in [
        ("one", &one, false, None, none),
        ("same", &same, false, None, none),
        (
            "two",
            &two,
            false,
            None,
            &[RULE_CHANGED, probe_rule::CHANGED, RULE_CHANGED],
        ),
        ("wide", &wide, false, None, &[RULE_CHANGED]),
        ("wide-named", &wide, false, Some(PRESENT), none),
        ("two-named", &two, false, Some(PRESENT), none),
        ("high", &high, false, None, &[probe_rule::CHANGED]),
        ("inhibit", &one, true, None, &[RULE_CHANGED, AREA_CHANGED]),
        ("wide-6", &wide, false, Some(6), &[RULE_CHANGED]),
        ("inhibit-6", &one, true, Some(6), &[AREA_CHANGED]),
        ("inhibit-named", &one, true, Some(PRESENT), none),
    ] {
        let said = replay_said(name, preset, inhibit, named);
        for (line, begins) in said.lines().zip(expected) {
            assert!(line.starts_with(begins), "{name}: {said}");
        }
        assert_eq!(
            said.matches("RULE CHANGED").count(),
            expected.len(),
            "{name}"
        );
    }
}

// Derivation: the old log names no rules, as one of a build before them. A session resumed from it
// judges its records again as it writes the new log, under the present rules, so the new log names
// them and its replay has nothing to say, where the old log's says the rules changed.
// REQ: OA-REG-136
#[test]
fn a_session_resumed_from_a_log_that_names_no_rules_names_them_in_its_own() {
    let dir = std::env::temp_dir().join(format!("oa-rules-resume-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let preset = format!(
        "{}volume=box,-900000000,900000000,-1800000000,1800000000,41300,60000,9260,2000\n",
        ACCEPTING_PRESET.replace(",5556,1000", ",9260,1000")
    );
    let (old, new) = (dir.join("old.oalog"), dir.join("new.oalog"));
    let mut runtime = runtime_on(&preset);
    let sha = crate::runtime::regional_adaptation_sha256(&runtime);
    let mut file = FileLog::create(&old, sha).unwrap();
    file.apply(&mut runtime, &LogInput::EnableSyntheticMsaw);
    assert_eq!(file.finish().stop, None);
    let mut runtime = runtime_on(&preset);
    let file = FileLog::create(&new, sha).unwrap();
    let (file, _) = crate::input_log_recover::resume(&old, None, file, &mut runtime).unwrap();
    assert_eq!(file.finish().stop, None);
    for (log, says) in [(&old, true), (&new, false)] {
        let said = crate::cli::replay_runtime_log(
            runtime_on(&preset),
            log,
            &crate::cli::MsawSource::Disabled,
            None,
        )
        .unwrap();
        assert_eq!(said.starts_with(RULE_CHANGED), says, "{said}");
        assert_eq!(said.contains("RULE CHANGED"), says, "{said}");
    }
    let _ = fs::remove_dir_all(&dir);
}

// Derivation: the preset has a 5,556 m minimum, which only eligible tracks may have, and no log
// holds the radar feed states that eligibility by radar needs. The settings record's evidence, the
// same in the live run and in every replay, names that.
// REQ: OA-CA-070
#[test]
fn the_settings_record_under_a_reduced_preset_says_radar_eligibility_is_not_in_the_log() {
    let settings = crate::separation_mode::parse_settings(
        b"OA-SEPARATION\t1\nbasis=radar\nadsb_areas_validated=no\nfeed_labels_non_direct=no\n",
    )
    .unwrap();
    let applied = crate::input_log::apply_input(
        &mut accepting_runtime(),
        &crate::input_log::LogInput::SeparationSettings(settings),
    );
    let line = applied.evidence.line();
    assert!(
        line.contains(crate::separation_mode::RADAR_NOT_IN_LOG),
        "{line}"
    );
}

pub(super) fn journal_rows(runner: &SessionRunner, kind: &str) -> Vec<String> {
    String::from_utf8(operator_journal_bytes(&runner.journal).to_vec())
        .unwrap()
        .lines()
        .filter(|line| line.starts_with(&format!("{kind}\t")))
        .map(str::to_owned)
        .collect()
}

// Derivation: a line that is not one of the four control verbs is bounded by `MAX_ACTION_BYTES`
// (128) when it is typed: 128 bytes parse, 129 are refused with the bound named before they take
// effect, so no such line reaches the log. HOLD is one of these (its longest form is under 128).
// A control line one byte over 1,024 is refused the same way. `SELECT` is the plain case.
// REQ: OA-REG-078
#[test]
fn a_line_over_its_own_bound_is_refused_before_it_takes_effect() {
    let hold = |n: usize| padded("HOLD", "ABC XYZ", n);
    let select = |n: usize| padded("SELECT", "ABC101", n);
    for build in [&hold as &dyn Fn(usize) -> String, &select] {
        assert_ne!(
            parse_action(&build(128)).err(),
            Some("action must be at most 128 printable ASCII bytes".to_owned())
        );
        assert_eq!(
            parse_action(&build(129)),
            Err("action must be at most 128 printable ASCII bytes".to_owned())
        );
    }
    for (_, head, tail) in control_lines() {
        assert_eq!(
            parse_action(&padded(&head, &tail, 1025)),
            Err("action must be at most 1024 printable ASCII bytes".to_owned())
        );
    }
}

// Derivation: the log's console bound and the console's own bound on the text it shows are both
// 128. The log refuses what the console shows only if the console shows more, which
// `with_results` and `update_overlay` (each cut to 128 characters, every one ASCII) do not.
// REQ: OA-REG-078
#[test]
fn the_log_console_bound_is_the_bound_of_the_text_the_console_shows() {
    assert_eq!(crate::input_log::MAX_CONSOLE_BYTES, MAX_ACTION_BYTES);
}

// Derivation: an accepted audited command typed while the writer is held on an earlier sync is
// shown on the console at once as recording and not yet accepted, and its record is not on disk:
// no console row says ACCEPTED. Once the writer is let go the next input finds the sync done and
// shows the command's result in the row of the same command. The last console row of the journal
// is the one that is on the console, so it is the one read each time.
// REQ: OA-REG-097
#[test]
fn an_audited_command_is_shown_as_recording_until_its_record_is_on_disk_and_then_as_accepted() {
    let log = std::env::temp_dir().join(format!("oa-recording-{}.oalog", std::process::id()));
    let (mut runner, _) = logged_runner_sync("recording", &log, true, false);
    let release = runner.log.as_mut().unwrap().hold_writer_for_test();
    let line = padded("CA_GROUP", "1 operate 60 ABC101,ABC102 EXERCISE", 64);
    run_line(&mut runner, &line);
    let last = |runner: &SessionRunner| journal_rows(runner, "CONSOLE").pop().unwrap_or_default();
    let shown = last(&runner);
    assert!(
        shown.contains(crate::input_log_file::RECORDING_MARK),
        "{shown}"
    );
    assert!(
        !shown.contains("ACCEPTED") || shown.contains("NOT YET ACCEPTED"),
        "{shown}"
    );
    assert_eq!(runner.recording.len(), 1);
    release.send(()).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !runner.recording.is_empty() {
        assert!(
            std::time::Instant::now() < until,
            "the record never became durable"
        );
        run_line(&mut runner, "NEXT");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let rows = journal_rows(&runner, "CONSOLE");
    let shown = rows.iter().rev().find(|row| row.contains("ACCEPTED"));
    assert!(shown.is_some(), "no row says accepted: {rows:?}");
    let shown = shown.unwrap();
    assert!(!shown.contains("NOT YET"), "{shown}");
    let _ = runner.log.take().unwrap().finish();
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
}

// Derivation: the preset's minimum is 5,556 m, below 5 NM. A log this build starts under it, by
// the console's start or by the command line's with no option, holds a settings record, so its
// replay has nothing to say of the rule; a log with none says it (the test above).
// REQ: OA-CA-070
#[test]
fn a_log_started_under_a_reduced_minimum_states_its_settings_and_replays_without_the_note() {
    for console in [true, false] {
        let log = std::env::temp_dir().join(format!(
            "oa-separation-stated-{console}-{}.oalog",
            std::process::id()
        ));
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let mut runtime = accepting_runtime();
        let model_sha = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut file = FileLog::create(&log, model_sha).unwrap();
        if console {
            start_entry_audit(&mut runtime, Some(&mut file), &std::env::temp_dir()).unwrap();
        } else {
            crate::session_rules::set_session_separation(&mut runtime, Some(&mut file), None)
                .unwrap();
        }
        assert_eq!(file.finish().stop, None);
        let replayed = crate::cli::replay_runtime_log(
            accepting_runtime(),
            &log,
            &crate::cli::MsawSource::Disabled,
            None,
        )
        .unwrap();
        assert!(
            !replayed.contains("SEPARATION RULE CHANGED"),
            "{console}: {replayed}"
        );
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let _ = fs::remove_file(&log);
    }
}
