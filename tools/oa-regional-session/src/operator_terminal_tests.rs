//! The device session while its virtual terminal is away and at its return, through the terminal's
//! own part of the loop ([`super::terminal`]) on a real session; only the input device is stood in for.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::log_limit_tests::run_line;
use super::loop_tests::{console_rows, nothing_waits, runner_with};
use super::terminal::{Keys, Terminal};
use super::*;
use oa_display_present::{input_snapshot_new, InputDeviceError, InputSnapshot};
use std::time::Duration;

/// An input device with this many records queued.
struct Queued(u32);

impl Keys for Queued {
    fn discard(&mut self, _wait_ms: u32) -> Result<(), InputDeviceError> {
        if self.0 == 0 {
            std::thread::sleep(Duration::from_millis(1));
            return Err(InputDeviceError::Timeout);
        }
        self.0 -= 1;
        Ok(())
    }

    fn resync(&mut self) -> Result<InputSnapshot, InputDeviceError> {
        Ok(input_snapshot_new())
    }
}

pub(super) struct Console {
    pub(super) runner: SessionRunner,
    pub(super) output: PathBuf,
    pub(super) log: PathBuf,
    terminal: Terminal,
    keys: Queued,
    line: String,
    shift: bool,
}

impl Console {
    /// A console with a frame shown, a flight selected and unit 1 as its actor.
    pub(super) fn new(name: &str) -> Self {
        let name = format!("terminal-{name}");
        let log = std::env::temp_dir().join(format!("oa-{name}-{}.oalog", std::process::id()));
        let (mut runner, output) = runner_with(&name, &log, 20, true);
        runner.defer_digests().unwrap();
        Self {
            runner,
            output,
            log,
            terminal: Terminal::new(Instant::now(), NATIVE_IDLE_LIMIT_SECONDS),
            keys: Queued(0),
            line: String::new(),
            shift: false,
        }
    }

    pub(super) fn pass(&mut self, active: bool) -> Result<bool, String> {
        self.terminal.pass(
            &mut self.runner,
            &mut self.keys,
            active,
            &mut self.line,
            &mut self.shift,
        )
    }

    /// Passes with the terminal away until `done`.
    fn away_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let began = Instant::now();
        while !done(self) {
            assert!(began.elapsed() < Duration::from_secs(20), "{what}");
            assert!(self.pass(false).unwrap());
        }
    }

    fn journal(&self) -> String {
        String::from_utf8_lossy(operator_journal_bytes(&self.runner.journal)).into_owned()
    }

    /// The fields of the journal's one row of `kind`.
    fn row(&self, kind: &str) -> Vec<String> {
        let journal = self.journal();
        let mut rows = journal
            .lines()
            .filter(|row| row.split('\t').next() == Some(kind));
        let row = rows.next().expect(kind);
        assert!(rows.next().is_none(), "one {kind}");
        row.split('\t').map(str::to_owned).collect()
    }

    pub(super) fn remove(self) {
        for file in [
            crate::input_log_file::evidence_path(&self.log),
            crate::log_stop::stop_path(&self.log),
            self.log,
        ] {
            let _ = fs::remove_file(file);
        }
        let _ = fs::remove_dir_all(self.output);
    }
}

// Derivation: groups of the recording are left, and no pass steps one, with the terminal the
// console's own or away: an entered NEXT does, and nothing else.
// REQ: OA-REG-016
#[test]
fn no_pass_steps_a_frame_and_next_does_whether_the_terminal_is_away_or_not() {
    let mut console = Console::new("next");
    let stepped = console.runner.next_batch;
    assert!(stepped < console.runner.batches.len());
    for active in [true, false] {
        for _ in 0..50 {
            assert_eq!(console.pass(active), Ok(!active));
            console.runner.service().unwrap();
        }
        assert_eq!(console.runner.next_batch, stepped, "own: {active}");
    }
    run_line(&mut console.runner, "NEXT");
    assert_eq!(console.runner.next_batch, stepped + 1);
    console.runner.finish_log().unwrap();
    console.remove();
}

// Derivation: an entry waits for its record when the terminal is left. It is settled while the
// terminal is away: accepted when the record lands, refused when its time (here none) is up first.
// The row it came to is still the console's row after the return, where the operator sees it, and
// the log replays to the evidence of the run.
// REQ: OA-REG-016, OA-REG-116
#[test]
fn an_entry_is_settled_while_the_terminal_is_away_and_its_row_is_there_on_return() {
    for (name, lands, result) in [
        ("accepted", true, "PO -> SECTOR2 ACCEPTED"),
        ("refused", false, "NOT RECORDED IN TIME"),
    ] {
        let mut console = Console::new(name);
        let held = crate::step_io::arm_held_after(&console.output, "audit-write", 0);
        run_line(&mut console.runner, "PO_REQUEST 2");
        run_line(&mut console.runner, "NEXT");
        for _ in 0..3 {
            assert!(console.pass(false).unwrap());
        }
        assert!(!nothing_waits(&console.runner), "{name}: it waits");
        if lands {
            held.release();
        } else {
            let log = console.runner.log.as_mut().unwrap();
            log.set_entry_limit_for_test(Duration::ZERO);
        }
        console.away_until(name, |c| {
            c.runner.waiting_entries.is_empty()
                && console_rows(&c.runner).last().unwrap().contains(result)
        });
        held.release();
        assert!(console.pass(true).unwrap(), "the return is a pass");
        let rows = console_rows(&console.runner);
        assert!(rows.last().unwrap().contains(result), "{name}: {rows:?}");
        console.away_until(name, |c| nothing_waits(&c.runner));
        console.runner.finish_log().unwrap();
        let replayed = replay_input_log_with_files(
            &console.log,
            &crate::cli::ModelSource::Synthetic,
            Some(&crate::input_log_file::evidence_path(&console.log)),
            None,
            &ConsoleFiles::default(),
        )
        .unwrap();
        assert!(
            replayed.starts_with("replay matches live evidence"),
            "{name}: {replayed}"
        );
        console.remove();
    }
}

// Derivation: a write that fails while the terminal is away is in the journal before the return. A
// failure that has a console row keeps it at the return; the stop of the log has none, so the
// notice of the return is drawn.
// REQ: OA-REG-016, OA-REG-078
#[test]
fn a_write_that_fails_while_the_terminal_is_away_is_told_then() {
    for (name, told, row) in [
        ("log", "INPUT_LOG\t", "VT REACQUIRED; READY"),
        (
            "refusal",
            "REFUSAL NOT RECORDED",
            "REFUSAL NOT RECORDED; REPORT TO TECHNICIAN (1 SO FAR)",
        ),
        (
            "archive",
            "ARCHIVE\t",
            "FRAME FILES NOT WRITTEN; REPORT TO TECHNICIAN (1 SO FAR)",
        ),
    ] {
        let mut console = Console::new(name);
        let sequence = console.runner.current_frame.as_ref().unwrap().sequence + 1;
        for in_the_way in [
            REFUSAL_AUDIT_FILE.to_owned(),
            format!("frame-{sequence:04}.txt"),
        ] {
            fs::create_dir(console.output.join(in_the_way)).unwrap();
        }
        let held = crate::step_io::arm_held_after(&console.output, "archive-frame", 0);
        if name == "archive" {
            run_line(&mut console.runner, "NEXT");
        }
        assert!(console.pass(false).unwrap());
        assert!(!console.journal().contains(told), "{name}: not yet");
        match name {
            "log" => console.runner.log.as_mut().unwrap().fail_a_write_for_test(),
            "refusal" => {
                console.runner.actor = Some(1);
                assert!(console.runner.record_limit_refusal("A ROW").unwrap());
            }
            _ => held.release(),
        }
        console.away_until(name, |c| c.journal().contains(told));
        assert!(console.pass(true).unwrap());
        let rows = console_rows(&console.runner);
        assert!(rows.last().unwrap().contains(row), "{name}: {rows:?}");
        held.release();
        let _ = console.runner.finish_log();
        console.remove();
    }
}

// Derivation: with a limit of no time at all every pass is past it. Those with the terminal away
// and the return go on, and the return starts the time again; the first pass after it with the
// terminal the console's own ends the session. Keys pressed while it is away are not the console's.
// REQ: OA-REG-016
#[test]
fn the_idle_limit_counts_only_the_time_the_terminal_is_the_consoles_own() {
    let mut console = Console::new("idle");
    console.terminal.idle_limit_seconds = 0;
    console.keys = Queued(3);
    let before = console.terminal.last_input;
    for _ in 0..10 {
        assert_eq!(console.pass(false), Ok(true));
    }
    assert_eq!(console.terminal.last_input, before);
    assert_eq!(console.pass(true), Ok(true));
    assert!(console.terminal.last_input > before, "it starts again");
    console.terminal.idle_limit_seconds = NATIVE_IDLE_LIMIT_SECONDS;
    assert_eq!(console.pass(true), Ok(false));
    console.terminal.idle_limit_seconds = 0;
    assert!(console.pass(true).unwrap_err().contains("idle limit"));
    let _ = console.runner.finish_log();
    console.remove();
}

// Derivation: what the operator had begun is gone when the terminal is left. The journal's row of
// the return ends with the time from the row of the leaving to it, and counts the records dropped.
// REQ: OA-REG-016
#[test]
fn the_journal_says_how_long_the_terminal_was_away_and_what_was_dropped() {
    let mut console = Console::new("journal");
    console.line = "SELECT".into();
    console.shift = true;
    console.keys = Queued(3);
    for _ in 0..5 {
        assert!(console.pass(false).unwrap());
    }
    assert!(console.line.is_empty() && !console.shift);
    assert!(console.runner.selected.is_none() && console.runner.actor.is_none());
    assert!(console.pass(true).unwrap());
    let (left, back) = (console.row("VT_RELEASE"), console.row("VT_REACQUIRE"));
    assert_eq!((left[2].as_str(), back[1].as_str()), ("6", "3"));
    let ns = |text: &String| text.parse::<u64>().unwrap();
    assert_eq!(ns(&back[8]), ns(&back[7]) - ns(&left[6]));
    assert!(ns(&back[8]) > 0);
    let _ = console.runner.finish_log();
    console.remove();
}
