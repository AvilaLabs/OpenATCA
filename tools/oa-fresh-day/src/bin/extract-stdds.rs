//! `extract-stdds --in DAYDIR --out NEWDIR [--check]`: the compact copy of a day's STDDS tracks.
//! `--check` checks an existing `--out` against `--in` instead of making it. Needs OPENATCA_DATA.
use oa_fresh_day::stdds_extract::{check, extract};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut input = None;
    let mut out = None;
    let mut checking = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--in" => input = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--check" => checking = true,
            _ => {
                eprintln!("extract-stdds: unknown option {a}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(input), Some(out)) = (input, out) else {
        eprintln!("usage: extract-stdds --in DAYDIR --out NEWDIR [--check]");
        return ExitCode::from(2);
    };
    if checking {
        return match check(&input, &out) {
            Ok(lines) => {
                for l in lines {
                    println!("CHECKED {l}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("extract-stdds: CHECK FAILED: {e}");
                ExitCode::from(1)
            }
        };
    }
    match extract(&input, &out) {
        Ok(c) => {
            println!(
                "frames {} messages {} tais messages {} tais records {} in box {} outside {} no position {} unreadable {} damaged frames {}",
                c.frames, c.messages, c.tais_messages, c.tais_records, c.in_box, c.outside_box,
                c.no_position, c.unreadable_messages, c.damaged_frames
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("extract-stdds: {e}");
            ExitCode::from(1)
        }
    }
}
