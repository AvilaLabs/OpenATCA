//! The nuisance rate of conflict alert and terrain warning on a recorded clip (row w2-01).
//!
//! `regional-nuisance --clip FILE [--msaw] [--list FILE]` runs the clip (`oa-adsb-clip` output) through the
//! regional runtime on a synthetic conflict-alert preset and prints the table of
//! `oa_regional_session::scale_nuisance`, and writes the loss and near alerts one to a line to
//! `--list FILE`. Build and run in release.

use oa_regional_session::scale_nuisance::run_clip;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: regional-nuisance --clip FILE [--msaw] [--list FILE]";

fn main() -> ExitCode {
    let mut clip: Option<PathBuf> = None;
    let mut list: Option<PathBuf> = None;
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
            "--list" => match args.next() {
                Some(path) => list = Some(PathBuf::from(path)),
                None => {
                    eprintln!("--list needs a path\n{USAGE}");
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
        Ok((text, alerts)) => {
            println!("{text}");
            if let Some(path) = list {
                let written = oa_sealed::refuse(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|()| std::fs::write(&path, alerts).map_err(|e| e.to_string()));
                if let Err(message) = written {
                    eprintln!("list not written: {message}");
                    return ExitCode::from(1);
                }
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("run failed: {message}");
            ExitCode::from(1)
        }
    }
}
