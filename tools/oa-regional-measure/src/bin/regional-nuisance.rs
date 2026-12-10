//! The nuisance rate of conflict alert and terrain warning on a recorded clip (row w2-01).
//!
//! `regional-nuisance --clip FILE [--msaw] [--list FILE]` runs the clip (`oa-adsb-clip` output) through the
//! regional runtime on a synthetic conflict-alert preset and prints the table of
//! `oa_regional_measure::scale_nuisance`, and writes the loss and near alerts one to a line to
//! `--list FILE`. Build and run in release.

use oa_regional_measure::scale_nuisance::{run_clip_probed, run_clip_rates, run_clip_trace};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: regional-nuisance --clip FILE [--msaw] [--list FILE] [--probe FILE --probe-out FILE] [--events FILE] [--vrate-bound FT_PER_MIN] [--no-feed-interval] [--aged-rate FT_PER_MIN_PER_S] [--dump-frame UNIX_S] | --rates --clip FILE";

fn set_aged_rate(value: Option<String>) -> Result<(), String> {
    let fpm_per_s = value
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| "--aged-rate needs a whole number".to_string())?;
    oa_regional_session::surveillance::set_measurement_aged_rate_fpm_per_s(fpm_per_s);
    Ok(())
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
            "--probe" => probe = args.next().map(PathBuf::from),
            "--events" => events_out = args.next().map(PathBuf::from),
            "--probe-out" => probe_out = args.next().map(PathBuf::from),
            "--msaw" => msaw = true,
            // The frame at or after this Unix second is taken apart in the report.
            "--dump-frame" => match args.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(at) => dump_at = Some(at),
                None => {
                    eprintln!("--dump-frame needs a Unix second\n{USAGE}");
                    return ExitCode::from(2);
                }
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
                    eprintln!("{text}\n{USAGE}");
                    return ExitCode::from(2);
                }
            }
            // The acceleration, in ft/min per second, of the margin of an aged reported rate (rule A').
            "--aged-rate" => {
                if let Err(text) = set_aged_rate(args.next()) {
                    eprintln!("{text}\n{USAGE}");
                    return ExitCode::from(2);
                }
            }
            "--rates" => rates = true,
            // --trace ADDR_A,ADDR_B FROM_UNIX_S TO_UNIX_S
            "--trace" => {
                let (a, f, t) = (args.next(), args.next(), args.next());
                let parsed = a.zip(f).zip(t).and_then(|((a, f), t)| {
                    let addrs: Option<Vec<u32>> = a
                        .split(',')
                        .map(|x| u32::from_str_radix(x, 16).ok())
                        .collect();
                    Some((addrs?, f.parse::<i64>().ok()?, t.parse::<i64>().ok()?))
                });
                match parsed {
                    Some(v) => trace = Some(v),
                    None => {
                        eprintln!("--trace needs ADDR,ADDR FROM TO\n{USAGE}");
                        return ExitCode::from(2);
                    }
                }
            }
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
    if let Some((addresses, from_s, to_s)) = trace {
        return match run_clip_trace(
            &clip,
            &addresses,
            from_s * 1_000_000_000,
            to_s * 1_000_000_000,
        ) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::from(1)
            }
        };
    }
    if rates {
        return match run_clip_rates(&clip) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::from(1)
            }
        };
    }
    let probes = match probe.map(|p| read_probes(&p)).transpose() {
        Ok(list) => list.unwrap_or_default(),
        Err(message) => {
            eprintln!("probe list: {message}");
            return ExitCode::from(2);
        }
    };
    match run_clip_probed(&clip, msaw, &probes, dump_at) {
        Ok((text, alerts, probed, events)) => {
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
            if let Some(path) = probe_out {
                let written = oa_sealed::refuse(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|()| std::fs::write(&path, probed).map_err(|e| e.to_string()));
                if let Err(message) = written {
                    eprintln!("probe output not written: {message}");
                    return ExitCode::from(1);
                }
            }
            if let Some(path) = events_out {
                let written = oa_sealed::refuse(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|()| std::fs::write(&path, events).map_err(|e| e.to_string()));
                if let Err(message) = written {
                    eprintln!("events not written: {message}");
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

/// Reads lines of `addr_a addr_b first_cycle_s` (the addresses in hex).
fn read_probes(path: &std::path::Path) -> Result<Vec<(u32, u32, i64)>, String> {
    let mut text = String::new();
    oa_sealed::open(path)
        .and_then(|mut file| std::io::Read::read_to_string(&mut file, &mut text))
        .map_err(|e| e.to_string())?;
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
