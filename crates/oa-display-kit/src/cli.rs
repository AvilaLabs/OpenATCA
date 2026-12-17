//! The program: reads the scenarios, plays them at a display, prints one line for each check and
//! exits non-zero when any check fails.

use crate::check::{evaluate, Status, Verdict};
use crate::play::{play, Recording};
use crate::scenario::{load_dir, ScenarioError};
use crate::DisplayUnderTest;
use std::path::Path;
/// The program's exit code.
pub type ExitCode = std::process::ExitCode;

/// The first line of every output. The kit reads what the display says; it has no camera.
pub const FIRST_LINE: &str =
    "This kit checks what the display says it did and cannot see pixels, so a display that lies defeats it.";

/// Where the committed scenarios are, from the root of the repository.
pub const DEFAULT_DIR: &str = "docs/interface/vectors/kit";

fn word(status: Status) -> &'static str {
    match status {
        Status::Pass => "PASS",
        Status::Fail => "FAIL",
        Status::NotCheckable => "NOT CHECKABLE",
    }
}

/// The plain-text report: the first line, what was played, then one line for each check with its
/// reason (and the example lines of a failure), then the count.
pub fn render(recording: &Recording, verdicts: &[Verdict]) -> String {
    let mut out = String::new();
    out.push_str(FIRST_LINE);
    out.push('\n');
    out.push_str(&format!(
        "OpenATCA display conformance kit: {} scenarios, {} frames handed over, {} entries made\n",
        recording.scenarios,
        recording.frames.len(),
        recording.entries.len()
    ));
    for v in verdicts {
        out.push_str(&format!("{}: {} - {}\n", word(v.status), v.id, v.reason));
        for note in &v.notes {
            out.push_str(&format!("    {note}\n"));
        }
    }
    let count = |s: Status| verdicts.iter().filter(|v| v.status == s).count();
    out.push_str(&format!(
        "{} passed, {} failed, {} not checkable\n",
        count(Status::Pass),
        count(Status::Fail),
        count(Status::NotCheckable)
    ));
    out
}

/// Plays the scenarios of `dir` (those named in `only`, when it is not empty) at `display`; the
/// text of the output and whether any check failed.
pub fn run_dir(
    display: &mut dyn DisplayUnderTest,
    dir: &Path,
    only: &[String],
) -> Result<(String, bool), ScenarioError> {
    let mut scenarios = load_dir(dir)?;
    if !only.is_empty() {
        scenarios.retain(|s| only.contains(&s.name));
        if scenarios.is_empty() {
            return Err(ScenarioError(format!("no scenario named {only:?}")));
        }
    }
    let recording = play(display, &scenarios);
    let verdicts = evaluate(&recording);
    let failed = verdicts.iter().any(|v| v.status == Status::Fail);
    Ok((render(&recording, &verdicts), failed))
}

const USAGE: &str = "usage: [--scenarios DIR] [--only NAME]...\n  --scenarios DIR  the recorded scenarios (default docs/interface/vectors/kit)\n  --only NAME      play only the scenario NAME (repeatable)\n";

/// The program for a display: `args` are the command line after the program's name. Prints the
/// output and gives the exit code: 0 when no check failed, 1 when one did, 2 for a bad command
/// line or scenarios that cannot be read.
pub fn main_with(display: &mut dyn DisplayUnderTest, args: &[String]) -> ExitCode {
    let mut dir = DEFAULT_DIR.to_owned();
    let mut only = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--scenarios", Some(value)) => dir = value.clone(),
            ("--only", Some(value)) => only.push(value.clone()),
            _ => {
                eprint!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    match run_dir(display, Path::new(&dir), &only) {
        Ok((text, failed)) => {
            print!("{text}");
            ExitCode::from(u8::from(failed))
        }
        Err(e) => {
            println!("{FIRST_LINE}");
            eprintln!("cannot read the scenarios: {e}");
            ExitCode::from(2)
        }
    }
}
