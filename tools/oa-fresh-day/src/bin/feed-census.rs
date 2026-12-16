//! `feed-census --stdds DAYDIR | --sfdps DAYDIR --from NS --to NS`: what a recorded feed publishes,
//! counted over a window of receive time. Needs OPENATCA_DATA. See docs/design/SHADOW_COMPARISON.md.
use oa_fresh_day::census::{sfdps_census, stdds_census};
use oa_fresh_day::feeds::{recordings_for, Window};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let (mut stdds, mut sfdps, mut from, mut to) = (None, None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--stdds" => stdds = args.next().map(PathBuf::from),
            "--sfdps" => sfdps = args.next().map(PathBuf::from),
            "--from" => from = args.next().and_then(|v| v.parse::<i64>().ok()),
            "--to" => to = args.next().and_then(|v| v.parse::<i64>().ok()),
            _ => {
                eprintln!("feed-census: unknown option {a}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(from), Some(to)) = (from, to) else {
        eprintln!("usage: feed-census (--stdds DAYDIR | --sfdps DAYDIR) --from UNIX_S --to UNIX_S");
        return ExitCode::from(2);
    };
    let window = Window {
        from_ns: from.saturating_mul(1_000_000_000),
        to_ns: to.saturating_mul(1_000_000_000),
    };
    let result = match (stdds, sfdps) {
        (Some(d), None) => recordings_for(&d, window).and_then(|f| stdds_census(&f, window)),
        (None, Some(d)) => recordings_for(&d, window).and_then(|f| sfdps_census(&f, window)),
        _ => Err("give one of --stdds and --sfdps".to_string()),
    };
    match result {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("feed-census: {e}");
            ExitCode::from(1)
        }
    }
}
