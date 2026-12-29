//! The switch-over orders at the console (OA-MIG-503): who may give them, that a cutover waits for
//! its record, and that a rollback takes effect whatever the disks and the engine do.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::super::log_limit_tests::run_line;
use super::super::log_stopped_tests::settled;
use super::super::loop_tests::long_recording;
use super::super::*;
use crate::sectors::{parse_config, parse_name, Source};
use crate::step_io::arm_held_after;

const CONFIG: &[u8] =
    b"sector S1\nsector S2\nposition P1\nposition P2\nassign S1 P1\nassign S2 P2\n";

struct Switching {
    runner: SessionRunner,
    output: PathBuf,
}

impl Switching {
    /// A console session with its entries deferred, stepped twice; with `supervisor`, a
    /// switch-over whose orders come from that position.
    fn new(name: &str, supervisor: Option<u32>) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-switch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let output = dir.join("out");
        let config = parse_config(CONFIG).unwrap();
        let sectors = match supervisor {
            Some(position) => config.switching_over(position).unwrap(),
            None => config,
        };
        let batches = parse_recording(long_recording(40).as_bytes()).unwrap();
        let loaded = Loaded {
            sectors: Some(&sectors),
            ..Loaded::default()
        };
        let model = crate::cli::ModelSource::Synthetic;
        let log = dir.join("input.log");
        let (mut runner, _, _) =
            init_runner_with_holds(&output, &model, batches, Some(&log), None, loaded).unwrap();
        for line in ["NEXT", "NEXT"] {
            run_line(&mut runner, line);
        }
        runner.input(&LogInput::DeferEntries).unwrap();
        Self { runner, output }
    }

    /// Enters `line` at position `unit` and waits out its record.
    fn order(&mut self, unit: u32, line: &str) {
        run_line(&mut self.runner, &format!("ACTOR {unit}"));
        run_line(&mut self.runner, line);
        settled(&mut self.runner);
    }

    fn source(&self, sector: &str) -> Option<Source> {
        let positions = crate::runtime::regional_positions(&self.runner.runtime);
        positions.sectors?.source(&parse_name(sector).unwrap())
    }

    /// The last console row that names `words`.
    fn row(&self, words: &str) -> String {
        let journal = String::from_utf8_lossy(operator_journal_bytes(&self.runner.journal));
        let row = journal.lines().rfind(|line| line.contains(words));
        row.unwrap_or_default().to_owned()
    }

    fn chain(&self) -> String {
        let bytes = oa_sealed::read(self.output.join(ENTRY_AUDIT_FILE)).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

// Derivation: both sectors start on legacy. Position 1 does not hold the configure role and is
// refused; position 2 does. While the chain takes no write the cutover has not happened; once its
// record is on it, S1 alone is on this system. Without the two-pass record the source reads
// OPENATCA while the write is held; without the role check the first order takes effect.
// REQ: OA-MIG-503
#[test]
fn a_cutover_is_the_supervisors_and_is_on_the_chain_before_it_takes_effect() {
    let mut session = Switching::new("cutover", Some(2));
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    assert_eq!(session.source("S2"), Some(Source::Legacy));
    session.order(1, "CUTOVER S1");
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    assert!(session.row("CUTOVER S1").contains("REFUSED"));

    let held = arm_held_after(&session.output, "audit-write", 0);
    run_line(&mut session.runner, "ACTOR 2");
    run_line(&mut session.runner, "CUTOVER S1");
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    held.release();
    settled(&mut session.runner);
    assert_eq!(session.source("S1"), Some(Source::OpenAtca));
    assert_eq!(session.source("S2"), Some(Source::Legacy));
    assert!(session.chain().contains("op\tcutover"));

    session.order(2, "CUTOVER S1");
    assert!(session.row("CUTOVER S1").contains("ON OPENATCA ALREADY"));
    session.order(2, "CUTOVER NOPE");
    assert!(session.row("CUTOVER NOPE").contains("REFUSED"));
}

// Derivation: a session started without `--cutover` has no source to move.
// REQ: OA-MIG-503
#[test]
fn a_session_with_no_switch_over_refuses_the_orders_and_names_no_source() {
    let mut session = Switching::new("plain", None);
    assert_eq!(session.source("S1"), None);
    session.order(2, "ROLLBACK S1");
    assert!(session.row("ROLLBACK S1").contains("REFUSED"));
    assert_eq!(session.source("S1"), None);
}

// Derivation: the chain takes no write. The rollback is in force at once and its row says the
// record is still being made; the record follows when the write returns. Were it held like a
// cutover, the source would still read OPENATCA here.
// REQ: OA-MIG-503
#[test]
fn a_rollback_takes_effect_while_the_audit_chain_does_not_answer() {
    let mut session = Switching::new("chain", Some(2));
    session.order(2, "CUTOVER S1");
    let held = arm_held_after(&session.output, "audit-write", 0);
    run_line(&mut session.runner, "ROLLBACK S1");
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    assert!(session.row("ROLLBACK S1 ACCEPTED").contains("RECORDING"));
    held.release();
    settled(&mut session.runner);
    assert!(session.chain().contains("op\trollback"));
}

// Derivation: the input log has stopped. The rollback is in force, and its row says the log does
// not hold it.
// REQ: OA-MIG-503
#[test]
fn a_rollback_takes_effect_with_the_input_log_stopped() {
    let mut session = Switching::new("log", Some(2));
    session.order(2, "CUTOVER S1");
    let log = session.runner.log.as_mut().unwrap();
    log.stop_for_test("the disk did not answer");
    session.order(2, "ROLLBACK S1");
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    assert!(session
        .row("ROLLBACK S1 ACCEPTED")
        .contains("NOT IN THE INPUT LOG"));
    assert!(session.chain().contains("op\trollback"));
}

// Derivation: a step could not finish, so the engine refuses entries. A rollback is taken all the
// same, and a cutover is not. Without the exception the source stays OPENATCA.
// REQ: OA-MIG-503
#[test]
fn a_rollback_takes_effect_in_a_failed_engine() {
    let mut session = Switching::new("failed", Some(2));
    session.order(2, "CUTOVER S1");
    crate::runtime::regional_fail_for_test(&mut session.runner.runtime);
    run_line(&mut session.runner, "ROLLBACK S1");
    assert_eq!(session.source("S1"), Some(Source::Legacy));
    let command = crate::sectors::SectorCommand {
        principal: 2,
        time_ns: 1,
        request: crate::sectors::SectorRequest::Source {
            sector: parse_name("S2").unwrap(),
            to: Source::OpenAtca,
        },
    };
    let _ = session.runner.input(&LogInput::Sector(command));
    assert_eq!(session.source("S2"), Some(Source::Legacy));
}
