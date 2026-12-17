//! `dis-drill`: the takeover drill. Runs the session and the simple thread on the same recorded
//! hour, compares them live, makes one fault in the session and measures what the simple thread
//! does about it.
//!
//! ```text
//! dis-drill --scenario none|kill|stall|poison --clip FILE --from-unix S --to-unix S
//!           --session-bin PATH --thread-bin PATH --snapshot FILE --out NEW_DIR
//!           [--speed 20] [--inject-update 900] [--poison-at-s 900] [--stale-s 3]
//!           [--resume-after-s N] [--kill-update N] [--max-wall-s 3000]
//!           [--thread-arg ARG]...
//! ```
//!
//! The session reads `NEW_DIR/input.oaf`, the hour cut from the clip (poisoned for `poison`). The
//! simple thread reads the same bytes from a pipe this program feeds, paced at `--speed` times real
//! time: the tee. The session is not a child of the thread or the feed, and nothing it does can reach
//! them. `kill` ends the session with SIGKILL and `stall` stops it with SIGSTOP when its
//! `--inject-update`th update has been read; with `--resume-after-s` the stalled session is let go
//! again after that many seconds, and with `--kill-update` it is then killed when its Nth update is
//! read. The mark (simple as the source) is the comparator's
//! selector: the display side of a switch is the interface of row w2-73, not made here.

use oa_dis_compare::args::number;
use oa_dis_compare::compare::Config;
use oa_dis_compare::drill::{cut_window, figures, paced_feed, poison, write_stream, Chunk};
use oa_dis_compare::live::{Live, LiveConfig};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn arg_err(m: &str) -> ExitCode {
    eprintln!("dis-drill: {m}");
    ExitCode::from(2)
}

fn signal(pid: u32, name: &str) {
    // seal-allow: signals a process the drill started; reads no input
    let _ = Command::new("kill").arg(name).arg(pid.to_string()).status();
}

struct Args {
    scenario: String,
    clip: PathBuf,
    from: i64,
    to: i64,
    session_bin: PathBuf,
    thread_bin: PathBuf,
    snapshot: PathBuf,
    out: PathBuf,
    speed: f64,
    inject_update: u64,
    poison_at: usize,
    stale: f64,
    resume_after: Option<f64>,
    kill_update: Option<u64>,
    max_wall: f64,
    /// Arguments handed on to the simple thread (its minima, for one).
    thread_args: Vec<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = std::env::args().skip(1);
    let (mut scenario, mut clip, mut from, mut to) = (String::new(), None, None, None);
    let (mut session_bin, mut thread_bin, mut snapshot, mut out) = (None, None, None, None);
    let (mut speed, mut inject_update, mut poison_at, mut stale) =
        (20.0f64, 900u64, 900usize, 3.0f64);
    let (mut resume_after, mut max_wall) = (None::<f64>, 3000.0f64);
    let mut kill_update = None::<u64>;
    let mut thread_args = Vec::new();
    while let Some(k) = a.next() {
        let Some(v) = a.next() else {
            return Err("an option has no value".to_string());
        };
        match k.as_str() {
            "--scenario" => scenario = v,
            "--clip" => clip = Some(PathBuf::from(v)),
            "--from-unix" => from = v.parse::<i64>().ok(),
            "--to-unix" => to = v.parse::<i64>().ok(),
            "--session-bin" => session_bin = Some(PathBuf::from(v)),
            "--thread-bin" => thread_bin = Some(PathBuf::from(v)),
            "--snapshot" => snapshot = Some(PathBuf::from(v)),
            "--out" => out = Some(PathBuf::from(v)),
            "--speed" => speed = number(Some(&v)),
            "--inject-update" => inject_update = v.parse::<u64>().unwrap_or(0),
            "--poison-at-s" => poison_at = v.parse::<usize>().unwrap_or(0),
            "--stale-s" => stale = number(Some(&v)),
            "--resume-after-s" => resume_after = Some(number(Some(&v))).filter(|x| x.is_finite()),
            "--kill-update" => kill_update = v.parse::<u64>().ok(),
            "--max-wall-s" => max_wall = number(Some(&v)),
            "--thread-arg" => thread_args.push(v),
            _ => return Err(format!("unknown option {k}")),
        }
    }
    if !["none", "kill", "stall", "poison"].contains(&scenario.as_str()) {
        return Err("--scenario none|kill|stall|poison".to_string());
    }
    let (
        Some(clip),
        Some(from),
        Some(to),
        Some(session_bin),
        Some(thread_bin),
        Some(snapshot),
        Some(out),
    ) = (clip, from, to, session_bin, thread_bin, snapshot, out)
    else {
        return Err("missing option (see the header of the program)".to_string());
    };
    if !(speed.is_finite() && speed > 0.0 && stale.is_finite() && max_wall.is_finite()) {
        return Err("a number is not a number".to_string());
    }
    Ok(Args {
        scenario,
        clip,
        from,
        to,
        session_bin,
        thread_bin,
        snapshot,
        out,
        speed,
        inject_update,
        poison_at,
        stale,
        resume_after,
        kill_update,
        max_wall,
        thread_args,
    })
}

/// The hour cut from the clip, poisoned for the poison scenario, and written to `input.oaf`.
fn make_input(a: &Args) -> Result<Vec<Chunk>, String> {
    let mut file = oa_sealed::open(&a.clip)
        .map(|f| std::io::BufReader::with_capacity(1 << 20, f))
        .map_err(|e| format!("{}: {e}", a.clip.display()))?;
    let mut chunks = cut_window(&mut file, a.from, a.to)?;
    if chunks.is_empty() {
        return Err("the window holds no frame".to_string());
    }
    if a.scenario == "poison" {
        chunks = poison(&chunks, a.poison_at);
    }
    let input = a.out.join("input.oaf");
    std::fs::File::create(&input)
        .and_then(|mut f| write_stream(&chunks, &mut f))
        .map_err(|e| format!("{}: {e}", input.display()))?;
    println!("input: {} chunks, {}", chunks.len(), input.display());
    Ok(chunks)
}

/// The session and the simple thread, each its own process.
fn spawn_both(a: &Args, record: &std::path::Path) -> Result<(Child, Child), String> {
    let open = |name: &str| std::fs::File::create(a.out.join(name));
    let (Ok(so), Ok(se), Ok(te)) = (open("session.out"), open("session.err"), open("thread.err"))
    else {
        return Err("cannot make the log files".to_string());
    };
    // seal-allow: starts the session on the drill's own slice copy in its output directory
    let session = Command::new(&a.session_bin)
        .args([
            "--whole-nas",
            "--daily",
            "--grade-files",
            "--open-alerts",
            "--clip",
        ])
        .arg(a.out.join("input.oaf"))
        .arg("--snapshot")
        .arg(&a.snapshot)
        .arg("--record")
        .arg(record)
        .stdin(Stdio::null())
        .stdout(so)
        .stderr(se)
        .spawn()
        .map_err(|e| format!("session: {e}"))?;
    let mut session = session;
    // seal-allow: starts the simple thread, fed from the drill's own slice copy
    let thread = Command::new(&a.thread_bin)
        .args(&a.thread_args)
        .arg("--out")
        .arg(a.out.join("simple.dis"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(te)
        .spawn();
    match thread {
        Ok(t) => Ok((session, t)),
        Err(e) => {
            let _ = session.kill();
            Err(format!("thread: {e}"))
        }
    }
}

/// What the loop saw of the session and the fault.
struct Seen {
    inject_wall: Option<i64>,
    session_status: Option<String>,
}

/// Polls the comparator every 40 ms, makes the fault when its update comes and ends when both
/// outputs are over, the comparator fails or the wall limit is spent.
fn drill_loop(a: &Args, live: &mut Live, session: &mut Child, report: &mut impl Write) -> Seen {
    let began = Instant::now();
    let mut lines = Vec::new();
    let mut kill_update = a.kill_update;
    let (mut updates, mut inject_at, mut resumed) = (0u64, None::<Instant>, false);
    let mut seen = Seen {
        inject_wall: None,
        session_status: None,
    };
    let mut quiet_since = Instant::now();
    loop {
        let now = Instant::now();
        let wall = wall_ms();
        lines.clear();
        live.poll(now, wall, &mut lines);
        for l in &lines {
            if l.starts_with('M') {
                updates += 1;
                quiet_since = now;
            }
            let _ = writeln!(report, "{l}");
        }
        let _ = report.flush();
        if seen.session_status.is_none() {
            if let Ok(Some(st)) = session.try_wait() {
                seen.session_status = Some(format!("{st}"));
                let _ = writeln!(report, "E\tsession_exit\twall_ms={wall}\tstatus={st}");
            }
        }
        let stalls = a.scenario == "stall";
        if seen.inject_wall.is_none()
            && updates >= a.inject_update
            && (a.scenario == "kill" || stalls)
        {
            seen.inject_wall = Some(wall);
            inject_at = Some(now);
            let _ = writeln!(
                report,
                "I\t{}\twall_ms={wall}\tafter_update={updates}",
                a.scenario
            );
            if stalls {
                signal(session.id(), "-STOP");
            } else {
                let _ = session.kill();
            }
        }
        if let (Some(r), Some(at), false, true) = (a.resume_after, inject_at, resumed, stalls) {
            if now.duration_since(at).as_secs_f64() >= r {
                resumed = true;
                signal(session.id(), "-CONT");
                let _ = writeln!(report, "I\tresume\twall_ms={wall}");
            }
        }
        if let (Some(k), true, None) = (kill_update, resumed, seen.session_status.as_ref()) {
            if updates >= k {
                kill_update = None;
                let _ = writeln!(report, "I\tkill\twall_ms={wall}\tafter_update={updates}");
                let _ = session.kill();
            }
        }
        let main_done = seen.session_status.is_some()
            || (seen.inject_wall.is_some()
                && stalls
                && a.resume_after.is_none()
                && kill_update.is_none());
        if live.error.is_some()
            || began.elapsed().as_secs_f64() > a.max_wall
            || (live.simple_ended.is_some()
                && (main_done || now.duration_since(quiet_since).as_secs_f64() > 8.0))
        {
            // Read what is left once more.
            std::thread::sleep(Duration::from_millis(300));
            lines.clear();
            live.poll(Instant::now(), wall_ms(), &mut lines);
            for l in &lines {
                let _ = writeln!(report, "{l}");
            }
            return seen;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn main() -> ExitCode {
    let a = match parse_args() {
        Ok(a) => a,
        Err(e) => return arg_err(&e),
    };
    if let Err(e) = std::fs::create_dir(&a.out) {
        return arg_err(&format!("{}: {e}", a.out.display()));
    }
    let record = a.out.join("record");
    if std::fs::create_dir(&record).is_err() {
        return arg_err("cannot make the record directory");
    }
    let chunks = match make_input(&a) {
        Ok(c) => c,
        Err(e) => return arg_err(&e),
    };
    let (mut session, mut thread) = match spawn_both(&a, &record) {
        Ok(p) => p,
        Err(e) => return arg_err(&e),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = thread.stdin.take().map(|mut pipe| {
        let stop = Arc::clone(&stop);
        let chunks = chunks.clone();
        let speed = a.speed;
        std::thread::spawn(move || {
            paced_feed(&chunks, speed, &mut pipe, &|| stop.load(Ordering::Relaxed))
        })
    });
    let cfg = LiveConfig {
        main_dir: record,
        simple_path: a.out.join("simple.dis"),
        want_open: true,
        compare: Config::default(),
        stale: Duration::from_secs_f64(a.stale),
    };
    let mut live = Live::new(cfg, Instant::now());
    let Ok(mut report) =
        std::fs::File::create(a.out.join("report.tsv")).map(std::io::BufWriter::new)
    else {
        return arg_err("cannot make report.tsv");
    };
    let seen = drill_loop(&a, &mut live, &mut session, &mut report);
    stop.store(true, Ordering::Relaxed);
    if let Some(f) = feeder {
        let sent = f.join().unwrap_or(0);
        println!("fed {sent} of {} chunks", chunks.len());
    }
    let session_note = match &seen.session_status {
        Some(s) => format!("exited on its own or by the fault: {s}"),
        None => {
            if a.scenario == "stall" {
                signal(session.id(), "-CONT");
            }
            let _ = session.kill();
            let st = session.wait().map(|s| s.to_string()).unwrap_or_default();
            format!("still running at the end, ended by the drill: {st}")
        }
    };
    let thread_status = thread.wait().map(|s| s.to_string()).unwrap_or_default();
    let _ = report.flush();
    // seal-allow: reads the report the drill wrote in its own output directory
    let text = std::fs::read_to_string(a.out.join("report.tsv")).unwrap_or_default();
    let fig = figures(&text, seen.inject_wall);
    let summary = format!(
        "scenario: {}\nclip window: {} to {} (unix s), speed {}, stale after {} s\ninput chunks: {}\nsession: {session_note}\nsimple thread exit: {thread_status}; stream ended: {}\nfault at wall {} ms\n{}\n{}",
        a.scenario,
        a.from,
        a.to,
        a.speed,
        a.stale,
        chunks.len(),
        live.simple_ended.clone().unwrap_or_else(|| "not ended".to_string()),
        seen.inject_wall.map_or_else(|| "none (the session's last update is taken)".to_string(), |w| w.to_string()),
        fig.text(),
        live.summary()
    );
    let _ = std::fs::write(a.out.join("summary.txt"), &summary);
    println!("{summary}");
    if live.error.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
