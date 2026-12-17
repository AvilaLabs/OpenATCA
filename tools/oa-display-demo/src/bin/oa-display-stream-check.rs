//! The conformance kit run at the reference display through the local stream, beside the run in
//! process: `oa-display-stream-check [--scenarios DIR]`. The two runs must give the same verdicts
//! and the same account of what was played; the one line that carries the display's own times
//! (`visible_time`) is compared by its status alone, because two runs never take the same time.
//! Exits 0 when they are the same and no check failed, 1 when they differ or a check failed, 2
//! when it could not run.

use oa_display_demo::check::compare;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut dir = PathBuf::from("docs/interface/vectors/kit");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--scenarios", Some(value)) => dir = PathBuf::from(value),
            _ => {
                eprintln!("usage: oa-display-stream-check [--scenarios DIR]");
                return ExitCode::from(2);
            }
        }
    }
    let run = match compare(&dir) {
        Ok(run) => run,
        Err(e) => {
            eprintln!("oa-display-stream-check: {e}");
            return ExitCode::from(2);
        }
    };
    print!("{}", run.through_stream);
    let same = run.same();
    println!(
        "through the stream: {} frames presented, {} dropped; the same verdicts as in process: {}",
        run.presented,
        run.dropped(),
        if same { "yes" } else { "NO" }
    );
    if !same {
        println!("--- in process ---\n{}", run.in_process);
    }
    if same && !run.failed && run.dropped() == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
