//! `dis-compare --main DIR --simple FILE [--report FILE] [--summary FILE] [--stale-s N]
//! [--idle-exit-s N] [--no-open-alerts] [--gate-m M]`
//!
//! Reads the session's record directory (`regional-scale-load --whole-nas --grade-files
//! --open-alerts --record DIR`) and the stream of `dis-thread` while both are written, and reports
//! each second. It ends when neither side has written for `--idle-exit-s` seconds (default 15) after
//! both have started, and then prints the summary.

use oa_dis_compare::args::number;
use oa_dis_compare::compare::Config;
use oa_dis_compare::live::{Live, LiveConfig};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage: dis-compare --main DIR --simple FILE [--report FILE] [--summary FILE] [--stale-s N] [--idle-exit-s N] [--no-open-alerts] [--gate-m M]";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut main_dir, mut simple, mut report, mut summary) = (None, None, None, None);
    let (mut stale, mut idle, mut open, mut gate) = (3.0f64, 15.0f64, true, 1852.0f64);
    while let Some(a) = args.next() {
        let mut v = || args.next();
        match a.as_str() {
            "--main" => main_dir = v().map(PathBuf::from),
            "--simple" => simple = v().map(PathBuf::from),
            "--report" => report = v().map(PathBuf::from),
            "--summary" => summary = v().map(PathBuf::from),
            "--stale-s" => stale = number(v().as_deref()),
            "--idle-exit-s" => idle = number(v().as_deref()),
            "--gate-m" => gate = number(v().as_deref()),
            "--no-open-alerts" => open = false,
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(main_dir), Some(simple)) = (main_dir, simple) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if !(stale.is_finite() && idle.is_finite() && gate.is_finite()) {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut out: Box<dyn Write> = match &report {
        Some(p) => match std::fs::File::create(p) {
            Ok(f) => Box::new(std::io::BufWriter::new(f)),
            Err(e) => {
                eprintln!("dis-compare: {}: {e}", p.display());
                return ExitCode::FAILURE;
            }
        },
        None => Box::new(std::io::stdout()),
    };
    let cfg = LiveConfig {
        main_dir,
        simple_path: simple,
        want_open: open,
        compare: Config {
            gate_m: gate,
            ..Config::default()
        },
        stale: Duration::from_secs_f64(stale),
    };
    let mut live = Live::new(cfg, Instant::now());
    let mut quiet_since = Instant::now();
    let mut lines = Vec::new();
    loop {
        let now = Instant::now();
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
        lines.clear();
        live.poll(now, wall, &mut lines);
        let busy = lines
            .iter()
            .any(|l| l.starts_with('M') || l.starts_with('S'));
        if busy {
            quiet_since = now;
        }
        for l in &lines {
            let _ = writeln!(out, "{l}");
        }
        let _ = out.flush();
        if let Some(e) = &live.error {
            eprintln!("dis-compare: {e}");
            break;
        }
        let started = live.main_last_wall.is_some() && live.simple_last_wall.is_some();
        if started && now.duration_since(quiet_since).as_secs_f64() >= idle {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let text = live.summary();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
    if let Some(p) = summary {
        let _ = std::fs::write(p, text);
    }
    if live.error.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
