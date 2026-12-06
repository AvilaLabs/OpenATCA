//! The nuisance rate of conflict alert and terrain warning on a recorded clip (row w2-01).
//!
//! `regional-nuisance --clip FILE [--msaw]` runs the clip (`oa-adsb-clip` output) through the
//! regional runtime on a synthetic conflict-alert preset and prints the table of
//! `oa_regional_session::scale_nuisance`. Build and run in release.

use oa_regional_session::scale_nuisance::run_clip;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: regional-nuisance --clip FILE [--msaw]";

fn main() -> ExitCode {
    let mut clip: Option<PathBuf> = None;
    let mut msaw = false;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--clip" => match args.next() {
                Some(path) => clip = Some(PathBuf::from(path)),
                None => {
                    eprintln!("--clip needs a path\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--msaw" => msaw = true,
            other => {
                eprintln!("unknown argument {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(clip) = clip else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run_clip(&clip, msaw) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("run failed: {message}");
            ExitCode::from(1)
        }
    }
}
