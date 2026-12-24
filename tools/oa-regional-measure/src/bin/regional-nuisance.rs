//! The nuisance rate of conflict alert and terrain warning on a recorded clip (row w2-01).
//!
//! `regional-nuisance --clip FILE [--msaw] [--list FILE]` runs the clip (`oa-adsb-clip` output) through the
//! regional runtime on a synthetic conflict-alert preset and prints the table of
//! `oa_regional_measure::scale_nuisance`, and writes the loss and near alerts one to a line to
//! `--list FILE`. Build and run in release.

use oa_regional_measure::scale_inhibit::parse_boxes;
use oa_regional_measure::scale_nuisance::{
    run_clip_rates, run_clip_trace, run_clip_windowed, ClipSetup,
};
use oa_regional_measure::scale_radar::AdsbGaps;
use oa_regional_measure::scale_spells::{compare, Spells};
use oa_regional_session::separation_mode::{parse_settings, SeparationSettings};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: regional-nuisance --clip FILE [--msaw] [--list FILE] [--probe FILE --probe-out FILE] [--events FILE] [--vrate-bound FT_PER_MIN] [--no-feed-interval] [--dump-frame UNIX_S] [--from UNIX_S --to UNIX_S] [--preset FILE] [--separation-config FILE] [--ca-inhibit FILE] [--radar DIR] [--adsb-gaps EVERY,LENGTH_S,PERIOD_S] [--spells FILE] | --rates --clip FILE | --compare-spells FILE FILE";

fn refuse(text: &str) -> ExitCode {
    eprintln!("{text}\n{USAGE}");
    ExitCode::from(2)
}

/// The arguments left and the window of Unix seconds, if one was asked for.
type Remaining = (std::vec::IntoIter<String>, Option<(i64, i64)>);

fn unix_second(text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .map_err(|_| format!("{text} is not a Unix second"))
}

/// Takes `--from UNIX_S --to UNIX_S` out of the arguments: only the part of the clip received from
/// the first (included) to the second (excluded) is measured (row w2-53).
fn window_option(args: Vec<String>) -> Result<Remaining, String> {
    let (mut rest, mut from, mut to) = (Vec::new(), None, None);
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        let mut arg = || {
            it.next()
                .ok_or_else(|| format!("{flag} needs a Unix second"))
        };
        match flag.as_str() {
            "--from" => from = Some(unix_second(&arg()?)?),
            "--to" => to = Some(unix_second(&arg()?)?),
            _ => rest.push(flag),
        }
    }
    let window = match (from, to) {
        (Some(f), Some(t)) if f < t => Some((f, t)),
        (None, None) => None,
        _ => return Err("--from and --to go together, from before to".to_string()),
    };
    Ok((rest.into_iter(), window))
}

/// The values of `--trace ADDR_A,ADDR_B FROM_UNIX_S TO_UNIX_S`.
fn trace_option(args: &mut impl Iterator<Item = String>) -> Option<(Vec<u32>, i64, i64)> {
    let (addresses, from, to) = (args.next()?, args.next()?, args.next()?);
    let addresses = addresses.split(',').map(|x| u32::from_str_radix(x, 16));
    let addresses = addresses.collect::<Result<_, _>>().ok()?;
    Some((addresses, from.parse().ok()?, to.parse().ok()?))
}

fn main() -> ExitCode {
    let mut clip: Option<PathBuf> = None;
    let mut list: Option<PathBuf> = None;
    let mut probe: Option<PathBuf> = None;
    let mut probe_out: Option<PathBuf> = None;
    let mut events_out: Option<PathBuf> = None;
    let mut trace: Option<(Vec<u32>, i64, i64)> = None;
    let mut rates = false;
    let mut msaw = false;
    let mut dump_at: Option<i64> = None;
    let mut preset: Option<PathBuf> = None;
    let mut separation: Option<PathBuf> = None;
    let mut inhibits: Option<PathBuf> = None;
    let mut radar: Option<PathBuf> = None;
    let mut adsb_gaps = None;
    let mut spells: Option<PathBuf> = None;
    let (mut args, window) = match window_option(std::env::args().skip(1).collect()) {
        Ok(split) => split,
        Err(text) => return refuse(&text),
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--clip" => match args.next() {
                Some(path) => clip = Some(PathBuf::from(path)),
                None => return refuse("--clip needs a path"),
            },
            "--list" => match args.next() {
                Some(path) => list = Some(PathBuf::from(path)),
                None => return refuse("--list needs a path"),
            },
            "--probe" => probe = args.next().map(PathBuf::from),
            "--events" => events_out = args.next().map(PathBuf::from),
            "--probe-out" => probe_out = args.next().map(PathBuf::from),
            "--msaw" => msaw = true,
            // A conflict-alert preset of facility ZAU, in place of the synthetic one.
            "--preset" => match args.next() {
                Some(path) => preset = Some(PathBuf::from(path)),
                None => return refuse("--preset needs a path"),
            },
            // The settings file of the session's own option of this name (OA-CA-091).
            "--separation-config" => match args.next() {
                Some(path) => separation = Some(PathBuf::from(path)),
                None => return refuse("--separation-config needs a path"),
            },
            // Areas to inhibit conflict alert in, a rectangle a line (`scale_inhibit::parse_boxes`).
            "--ca-inhibit" => match args.next() {
                Some(path) => inhibits = Some(PathBuf::from(path)),
                None => return refuse("--ca-inhibit needs a path"),
            },
            // Simulated radar of the clip, the files of `oa-sensorsim --grid`.
            "--radar" => match args.next() {
                Some(path) => radar = Some(PathBuf::from(path)),
                None => return refuse("--radar needs a directory"),
            },
            "--adsb-gaps" => match args.next().as_deref().and_then(AdsbGaps::parse) {
                Some(gaps) => adsb_gaps = Some(gaps),
                None => return refuse("--adsb-gaps needs EVERY,LENGTH_S,PERIOD_S"),
            },
            "--spells" => match args.next() {
                Some(path) => spells = Some(PathBuf::from(path)),
                None => return refuse("--spells needs a path"),
            },
            "--compare-spells" => match (args.next(), args.next()) {
                (Some(before), Some(after)) => return compare_spells(&before, &after),
                _ => return refuse("--compare-spells needs two files of --spells"),
            },
            // The frame at or after this Unix second is taken apart in the report.
            "--dump-frame" => match args.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(at) => dump_at = Some(at),
                None => return refuse("--dump-frame needs a Unix second"),
            },
            "--no-feed-interval" => {
                oa_regional_session::surveillance::set_measurement_no_feed_interval()
            }
            "--vrate-bound" => {
                let set = args
                    .next()
                    .and_then(|v| v.parse::<u32>().ok())
                    .ok_or_else(|| "--vrate-bound needs a whole number".to_string())
                    .and_then(oa_regional_session::surveillance::set_measurement_vrate_bound_fpm);
                if let Err(text) = set {
                    return refuse(&text);
                }
            }
            "--rates" => rates = true,
            "--trace" => match trace_option(&mut args) {
                Some(asked) => trace = Some(asked),
                None => return refuse("--trace needs ADDR,ADDR FROM TO"),
            },
            other => return refuse(&format!("unknown argument {other}")),
        }
    }
    let Some(clip) = clip else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if let Some((addresses, from_s, to_s)) = trace {
        let (from_ns, to_ns) = (from_s * 1_000_000_000, to_s * 1_000_000_000);
        return printed(run_clip_trace(&clip, &addresses, from_ns, to_ns));
    }
    if rates {
        return printed(run_clip_rates(&clip));
    }
    let probes = match probe.map(|p| read_probes(&p)).transpose() {
        Ok(list) => list.unwrap_or_default(),
        Err(message) => {
            eprintln!("probe list: {message}");
            return ExitCode::from(2);
        }
    };
    let preset = match preset.map(|p| read_text(&p)).transpose() {
        Ok(text) => text,
        Err(message) => return refuse(&format!("preset: {message}")),
    };
    let areas = inhibits.map(|p| read_text(&p).and_then(|t| parse_boxes(&t)));
    let areas = match areas.transpose() {
        Ok(areas) => areas.unwrap_or_default(),
        Err(message) => return refuse(&message),
    };
    let setup = ClipSetup {
        inhibits: &areas,
        radar: radar.as_deref(),
        adsb_gaps,
        spells: spells.as_deref(),
        preset: preset.as_deref(),
        separation: match separation.map(|p| read_separation(&p)).transpose() {
            Ok(settings) => settings,
            Err(message) => return refuse(&message),
        },
    };
    match run_clip_windowed(&clip, msaw, &probes, dump_at, window, &setup) {
        Ok((text, alerts, probed, events)) => {
            println!("{text}");
            for (path, contents, what) in [
                (list, alerts, "list"),
                (probe_out, probed, "probe output"),
                (events_out, events, "events"),
            ] {
                if let Some(Err(message)) = path.map(|p| write_text(&p, &contents)) {
                    eprintln!("{what} not written: {message}");
                    return ExitCode::from(1);
                }
            }
            ExitCode::SUCCESS
        }
        Err(message) => failed(&format!("run failed: {message}")),
    }
}

/// Prints what the second run did to the spells of the first.
fn compare_spells(before: &str, after: &str) -> ExitCode {
    let read = |path: &str| read_text(path.as_ref()).and_then(|text| Spells::parse(&text));
    printed(read(before).and_then(|before| Ok(compare(&before, &read(after)?))))
}

/// Prints a run's text, or says why there is none.
fn printed(text: Result<String, String>) -> ExitCode {
    match text {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(message) => failed(&message),
    }
}

/// Says why a run gave nothing.
fn failed(text: &str) -> ExitCode {
    eprintln!("{text}");
    ExitCode::from(1)
}

/// Writes one output file, never into the sealed days.
fn write_text(path: &std::path::Path, contents: &str) -> Result<(), String> {
    oa_sealed::refuse(path).map_err(|e| e.to_string())?;
    std::fs::write(path, contents).map_err(|e| e.to_string())
}

/// Reads a separation settings file (OA-CA-091).
fn read_separation(path: &std::path::Path) -> Result<SeparationSettings, String> {
    parse_settings(read_text(path)?.as_bytes())
}

fn read_text(path: &std::path::Path) -> Result<String, String> {
    let mut text = String::new();
    oa_sealed::open(path)
        .and_then(|mut file| std::io::Read::read_to_string(&mut file, &mut text))
        .map_err(|e| e.to_string())?;
    Ok(text)
}

/// Reads lines of `addr_a addr_b first_cycle_s` (the addresses in hex).
fn read_probes(path: &std::path::Path) -> Result<Vec<(u32, u32, i64)>, String> {
    let text = read_text(path)?;
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split_whitespace();
        let (Some(a), Some(b), Some(s)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!("bad line {line:?}"));
        };
        let hex = |t: &str| u32::from_str_radix(t, 16).map_err(|e| e.to_string());
        out.push((
            hex(a)?,
            hex(b)?,
            s.parse::<i64>().map_err(|e| e.to_string())?,
        ));
    }
    Ok(out)
}
