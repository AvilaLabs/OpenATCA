//! `oa-serve-witness run FOLDER` answers the two engines of a session on `FOLDER/witness.sock` until it
//! is ended, and `oa-serve-witness show FOLDER` prints its record (tools/oa-serve-witness/README.md).
//! It ends with status 1 and the reason when it cannot go on.

use oa_serve_witness::rule::{shown, Record};
use oa_serve_witness::{folder, serve};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: oa-serve-witness run FOLDER | show FOLDER";

/// The record as `show` prints it: as its file has it, with the term as a person is shown it.
fn printed(record: &Record) -> String {
    let plain = format!("\nterm {}\n", record.term);
    let said = format!("\nterm {}\n", shown(record.term));
    folder::text(record).replace(&plain, &said)
}

fn run(args: &[String]) -> Result<(), String> {
    let [command, dir] = args else {
        return Err(USAGE.into());
    };
    let dir = Path::new(dir);
    match command.as_str() {
        "run" => serve::run(dir),
        "show" => {
            if !dir.is_dir() {
                return Err(format!("{}: no such folder", dir.display()));
            }
            let record = folder::read(dir)?;
            let text = record.map_or_else(|| "no record\n".into(), |r| printed(&r));
            std::io::stdout()
                .write_all(text.as_bytes())
                .map_err(|e| format!("standard output: {e}"))
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oa-serve-witness: {error}");
            ExitCode::FAILURE
        }
    }
}
