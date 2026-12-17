//! `dis-thread`: reads OAF1 frames of ADS-B reports and writes the `DIS2` record stream.
//!
//! `dis-thread [--input FILE|-] [--out FILE|-] [--follow] [--from UNIX_S] [--to UNIX_S] [--max-cycles N] [--min-h-m M] [--min-v-ft F]`

use dis_thread::run::{run, Options};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: dis-thread [--input FILE|-] [--out FILE|-] [--follow] [--from UNIX_S] [--to UNIX_S] [--max-cycles N] [--min-h-m M] [--min-v-ft F]";

fn parse() -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| USAGE.to_string());
        match a.as_str() {
            "--input" => {
                let v = value()?;
                o.input = (v != "-").then(|| PathBuf::from(v));
            }
            "--out" => {
                let v = value()?;
                o.out = (v != "-").then(|| PathBuf::from(v));
            }
            "--follow" => o.follow = true,
            "--from" => o.from_s = Some(value()?.parse().map_err(|_| USAGE.to_string())?),
            "--to" => o.to_s = Some(value()?.parse().map_err(|_| USAGE.to_string())?),
            "--min-h-m" => o.min_h_m = Some(value()?.parse().map_err(|_| USAGE.to_string())?),
            "--min-v-ft" => o.min_v_ft = Some(value()?.parse().map_err(|_| USAGE.to_string())?),
            "--max-cycles" => o.max_cycles = value()?.parse().map_err(|_| USAGE.to_string())?,
            _ => return Err(USAGE.to_string()),
        }
    }
    Ok(o)
}

fn main() -> ExitCode {
    let o = match parse() {
        Ok(o) => o,
        Err(m) => {
            eprintln!("{m}");
            return ExitCode::from(2);
        }
    };
    match run(&o) {
        Ok(_) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("dis-thread: {m}");
            ExitCode::FAILURE
        }
    }
}
