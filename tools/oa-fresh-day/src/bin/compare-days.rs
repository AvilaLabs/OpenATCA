//! `compare-days --first DIR --second DIR [--seconds N] [--names A,B]`: two replay records of the same days,
//! compared second by second, tracks and alerts (row w2-67, docs/design/FRESH_DAY.md). Exit 0 when
//! every second is identical, 1 when one differs, 2 on a usage error. Needs OPENATCA_DATA.
use oa_fresh_day::day_compare::{compare, report};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let (mut first, mut second, mut seconds) = (None, None, None);
    let mut names = ("first".to_string(), "second".to_string());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--first" => first = args.next().map(PathBuf::from),
            "--second" => second = args.next().map(PathBuf::from),
            "--seconds" => seconds = args.next().and_then(|n| n.parse::<u32>().ok()),
            "--names" => {
                if let Some((x, y)) = args.next().as_deref().and_then(|n| n.split_once(',')) {
                    names = (x.to_string(), y.to_string());
                }
            }
            _ => {
                eprintln!("compare-days: unknown option {a}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(first), Some(second)) = (first, second) else {
        eprintln!("usage: compare-days --first DIR --second DIR [--seconds N] [--names A,B]");
        return ExitCode::from(2);
    };
    match compare(&first, &second, seconds) {
        Ok(c) => {
            print!("{}", report(&c, &names.0, &names.1));
            ExitCode::from(u8::from(c.identical != c.seconds))
        }
        Err(e) => {
            eprintln!("compare-days: {e}");
            ExitCode::from(2)
        }
    }
}
