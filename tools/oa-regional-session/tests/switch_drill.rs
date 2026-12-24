//! A switch from one engine process to another (row w5-04): the engine is killed with
//! SIGKILL and another process takes over from its input log with `resume`, again and again.
//!
//! The engine is this test binary run again with `OA_SWITCH_DIR` set. It runs the session runtime on
//! the synthetic load with a flight plan, handoffs and a conflict-alert preset, logs to a real file
//! as the console does, and prints one line a cutoff. The parent is the display and the judge: it
//! compares what each engine shows with a run nobody interrupted. An engine takes its seconds as fast as
//! it can, so its log waits for the disk; it stands still where a test needs to know what the log holds.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface::{silence_take, SilenceWatch, ACK_SUPPRESSED};
use oa_regional_session::alert_control::{AlertControlCommand, AlertControlRequest};
use oa_regional_session::durable_sync::Pacing;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::host_faults::HostWatch;
use oa_regional_session::input::parse_event_line;
use oa_regional_session::input_log::LogInput;
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::input_log_recover::resume;
use oa_regional_session::runtime::{regional_adaptation_sha256, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime_with_ca_preset, profile_for};
use oa_regional_session::ReceiptBatch;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECOND: i64 = 1_000_000_000;
/// The longest a switch from one engine to another may leave the display without a frame.
const GAP_LIMIT: Duration = Duration::from_secs(5);
const PRESET: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";
const LOAD: LoadSpec = LoadSpec {
    seed: 20_261_224,
    aircraft: 160,
    variant: LoadVariant::Dense,
};

fn env(name: &str) -> Option<u32> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

fn runtime() -> RegionalRuntime {
    new_runtime_with_ca_preset(centre_for(LOAD.variant), profile_for(true), false, PRESET)
        .expect("runtime")
}

/// The load's reports of `second` and the flight rows due then: a plan with an owner, then an offer
/// and its acceptance, and an offer that stands to the end.
fn batch(load: &ScaleLoad, second: u32) -> ReceiptBatch {
    let mut batch = load.batch(second).unwrap();
    let rows: &[&str] = match second {
        2 => &["PLAN\tPLAN00000001\t2", "ADDRESS", "OWNER\tSECTOR1"],
        20 => &["HO_OFFER\tSECTOR2"],
        100 => &["HO_ACCEPT\tSECTOR2"],
        150 => &["HO_OFFER\tSECTOR3"],
        _ => &[],
    };
    let (at, address) = (batch.receipt_ns, load.addresses()[0]);
    for (n, row) in rows.iter().enumerate() {
        let sequence = (u64::from(second) << 20) + 900_000 + n as u64;
        let line = format!(
            "v1\t{at}\t{at}\t{sequence}\tFLIGHT\t{:032X}\t{address:06X}\tZAU1\tFLIGHT\t{row}",
            0xF11u128
        );
        batch.events.push(parse_event_line(&line).unwrap());
    }
    batch
}

/// The engine: the child's whole life.
#[test]
fn engine_child() {
    let Some(dir) = std::env::var_os("OA_SWITCH_DIR").map(PathBuf::from) else {
        return;
    };
    let last = env("OA_SWITCH_LAST").unwrap();
    let entry_at = env("OA_SWITCH_ENTRY");
    let load = ScaleLoad::new(LOAD);
    let mut rt = runtime();
    let mut log = FileLog::create(&dir.join("log"), regional_adaptation_sha256(&rt)).unwrap();
    log.side_mut().entry_audit_path = Some(dir.join("chain"));
    log.set_pacing(Pacing::Unpaced);
    let mut watch = HostWatch::new();
    let mut first = 1;
    if let Some(old) = std::env::var_os("OA_SWITCH_OLD") {
        let began = Instant::now();
        let (old, chain) = (Path::new(&old), Path::new(&old).with_file_name("chain"));
        let (taken, resumed) = resume(old, Some(&chain), log, &mut rt).expect("resume");
        log = taken;
        first = u32::try_from(resumed.cutoffs).unwrap() + 1;
        println!("resumed\t{}\t{}", first - 1, began.elapsed().as_millis());
        watch = HostWatch::after_restart(resumed.last_stamp.unwrap(), resumed.stopped.is_some());
        // A feed that does not give its past again goes on at a later second.
        first = env("OA_SWITCH_FIRST").unwrap_or(first);
    } else {
        oa_regional_session::input_log_audit::start(&mut log, &mut rt).unwrap();
        let registry = REGISTRY.to_vec();
        for input in [LogInput::SetAudit { registry }, LogInput::DeferEntries] {
            log.apply_strict(&mut rt, &input).unwrap();
        }
    }
    let stand = env("OA_SWITCH_LIFE").map(|cutoffs| first + cutoffs - 1);
    let stand = env("OA_SWITCH_STAND").or(stand);
    let origin = Instant::now();
    for second in first..=last {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let stamp = Stamp {
            wall_ms: i64::try_from(wall.as_millis()).unwrap(),
            monotonic_ns: u64::try_from(origin.elapsed().as_nanos()).unwrap(),
        };
        for n in watch.before_cutoff(stamp).into_iter().flatten() {
            let (class, value) = (n.class, n.value);
            log.apply(&mut rt, &LogInput::HostNotice { class, value });
        }
        let batch = batch(&load, second);
        let applied = log.apply(&mut rt, &LogInput::Step { batch, stamp });
        let done = u64::try_from(origin.elapsed().as_nanos()).unwrap();
        watch.after_frame(stamp.monotonic_ns, done);
        let Some(frame) = applied.frame else {
            println!("refused\t{second}\t{}", applied.evidence.line());
            continue;
        };
        let s = &frame.surveillance;
        let handoffs: Vec<_> = frame
            .flight_data
            .iter()
            .map(|f| (f.owner_unit, f.handoff_state, f.handoff_to))
            .collect();
        let picture = oa_sha256::sha256(
            format!("{:?}{:?}{:?}{handoffs:?}", s.tracks, s.flags, s.ca_open).as_bytes(),
        );
        let shown = rt.presentation_frame().unwrap();
        let alerts: Vec<String> = shown
            .alerts
            .iter()
            .map(|a| {
                format!(
                    "{}:{:X}:{:X}:{}:{}",
                    a.net, a.key_a, a.key_b, a.start_ns, a.ack
                )
            })
            .collect();
        println!(
            "cutoff\t{second}\t{}\t{}\t{}\t{}\t{}",
            shown.header.sequence,
            oa_sha256::to_hex(&picture),
            handoffs.first().map_or(0, |h| h.1),
            alerts.join(" "),
            shown
                .statuses
                .iter()
                .any(|s| s.text.as_str().starts_with("FEED TRACK LOST"))
        );
        if entry_at == Some(second) {
            let pair = &s.ca_open[0];
            let command = AlertControlCommand {
                principal: 1,
                time_ns: u64::from(second) * SECOND as u64,
                reason: "CONTROLLER ENTRY".into(),
                role: None,
                request: AlertControlRequest::PairSuppress {
                    addr_a: pair.addr_a,
                    addr_b: pair.addr_b,
                    duration_ns: 60 * SECOND,
                },
            };
            let applied = log.apply(&mut rt, &LogInput::AlertControl(command));
            println!(
                "entry\t{:X}:{:X}\t{:?}",
                pair.addr_a, pair.addr_b, applied.outcome
            );
        }
        if stand == Some(second) {
            // All that is logged is in the file, and nothing follows it until the engine is killed (or
            // the drill is gone, which ends the wait).
            log.sync_beside_step();
            println!("held\t{second}\t{:?}", log.stop());
            let _ = std::io::stdin().read_line(&mut String::new());
            return;
        }
        if entry_at == Some(second) {
            while !log.settle_due(&mut rt) {
                log.wait_for_entries(&mut rt, Duration::from_millis(100));
            }
        }
        for (ticket, text) in log.take_resolutions() {
            println!("told\t{second}\t{ticket}\t{text}");
        }
    }
    println!("finished\t{:?}", log.finish().stop);
}

/// A figure of the drill, on the error stream itself: the harness keeps what a passing test prints.
macro_rules! say {
    ($($cell:tt)*) => {{
        let mut err = std::io::stderr();
        writeln!(err, $($cell)*).unwrap();
    }};
}

/// A child the drill started; killed and reaped when dropped, by its handle.
struct Engine(Child, BufReader<std::process::ChildStdout>);

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Engine {
    fn start(dir: &Path, old: Option<&Path>, settings: &[(&str, u32)]) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "engine_child", "--nocapture", "--test-threads=1"])
            .env("OA_SWITCH_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(old) = old {
            command.env("OA_SWITCH_OLD", old.join("log"));
        }
        for (name, value) in settings {
            command.env(name, value.to_string());
        }
        let mut child = command.spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self(child, out)
    }

    /// The next line that is the engine's own, in cells.
    fn next(&mut self) -> Option<Vec<String>> {
        loop {
            let mut line = String::new();
            if self.1.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.strip_prefix("test engine_child ... ").unwrap_or(&line);
            let cells: Vec<String> = line
                .trim_end_matches('\n')
                .split('\t')
                .map(str::to_owned)
                .collect();
            if [
                "resumed", "cutoff", "refused", "entry", "told", "held", "finished",
            ]
            .contains(&cells[0].as_str())
            {
                return Some(cells);
            }
        }
    }

    /// What the engine says until it stands still, its log whole in the file at `second`.
    fn until_held(&mut self, second: u32) -> Vec<Vec<String>> {
        let mut said = Vec::new();
        loop {
            let cells = self.next().expect("the engine stands still");
            if cells[0] == "held" {
                assert_eq!(cells[1..], [second.to_string(), "None".to_owned()]);
                return said;
            }
            said.push(cells);
        }
    }
}

/// What the display was given at one cutoff.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    second: u32,
    /// The frame's number, which is no part of the picture ([`Shown::unnumbered`]).
    sequence: u64,
    picture: String,
    handoff: u8,
    alerts: BTreeSet<String>,
    /// The surveillance feed is said to be lost.
    lost: bool,
}

impl Shown {
    fn unnumbered(&self) -> Self {
        Self {
            sequence: 0,
            ..self.clone()
        }
    }
}

fn shown(cells: &[String]) -> Option<Shown> {
    (cells[0] == "cutoff").then(|| Shown {
        second: cells[1].parse().unwrap(),
        sequence: cells[2].parse().unwrap(),
        picture: cells[3].clone(),
        handoff: cells[4].parse().unwrap(),
        alerts: cells[5]
            .split(' ')
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect(),
        lost: cells[6].parse().unwrap(),
    })
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-switch-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The run nobody interrupts, to cutoff `last`.
fn uninterrupted(name: &str, last: u32) -> Vec<Shown> {
    let dir = scratch(name);
    let mut engine = Engine::start(&dir, None, &[("OA_SWITCH_LAST", last)]);
    let mut run = Vec::new();
    while let Some(cells) = engine.next() {
        run.extend(shown(&cells));
    }
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(run.len(), last as usize);
    run
}

// Every switch is a SIGKILL three cutoffs into an engine's life and a new process that resumes its
// log. The feed gives again what the log had not kept. An engine stands still after its fourth cutoff, so
// a display slow to kill it does not use up the run. Every frame's number is higher than that of any
// frame shown before it, by whichever engine.
//
// Each gap between the last frame of one engine and the first of the next is printed against the limit
// of 5 s and is not judged: the taking engine rebuilds the session from the start of its log, which
// takes longer the longer the session is, and this one ends at 430 cutoffs. Gaps within the limit here
// say nothing of a session of hours.
// REQ: OA-REG-109
#[test]
fn a_hundred_switches_keep_the_picture_the_alerts_and_the_handoffs_when_the_feed_is_given_again() {
    const SWITCHES: usize = 100;
    const LAST: u32 = 430;
    let reference = uninterrupted("reference", LAST);
    let with_alert = reference.iter().filter(|s| !s.alerts.is_empty()).count();
    let states: BTreeSet<u8> = reference.iter().map(|s| s.handoff).collect();
    say!("reference\tcutoffs with an alert {with_alert} of {LAST}\thandoff states {states:?}");
    assert!(with_alert > 100 && states.len() > 1);
    let last = [("OA_SWITCH_LAST", LAST), ("OA_SWITCH_LIFE", 4)];
    let mut dir = scratch("node-0");
    let mut engine = Engine::start(&dir, None, &last);
    let (mut silence, began) = (SilenceWatch::default(), Instant::now());
    let (mut again, mut highest, mut longest) = (0u32, 0u64, Duration::ZERO);
    let mut over = 0u32;
    let mut newest = 0;
    for switch in 1..=SWITCHES {
        for _ in 0..3 {
            let seen = std::iter::from_fn(|| engine.next())
                .find_map(|c| shown(&c))
                .unwrap();
            let due = &reference[seen.second as usize - 1];
            assert_eq!(seen.unnumbered(), due.unnumbered(), "switch {switch}");
            assert!(seen.sequence > highest, "switch {switch}");
            highest = seen.sequence;
            let now = u64::try_from(began.elapsed().as_nanos()).unwrap();
            assert!(silence_take(&mut silence, now, seen.sequence, None));
            newest = seen.second;
        }
        let killed = Instant::now();
        engine.0.kill().unwrap();
        engine.0.wait().unwrap();
        let next = scratch(&format!("node-{switch}"));
        engine = Engine::start(&next, Some(&dir), &last);
        let resumed = engine.next().unwrap();
        let kept: u32 = resumed[1].parse().unwrap();
        let first = std::iter::from_fn(|| engine.next())
            .find_map(|c| shown(&c))
            .unwrap();
        let gap = killed.elapsed();
        let due = &reference[kept as usize];
        assert_eq!(first.unnumbered(), due.unnumbered(), "switch {switch}");
        assert!(first.sequence > highest, "switch {switch}");
        highest = first.sequence;
        let now = u64::try_from(began.elapsed().as_nanos()).unwrap();
        assert!(silence_take(&mut silence, now, first.sequence, None));
        // The log can hold a cutoff more than the display was given.
        again += newest.saturating_sub(kept);
        longest = longest.max(gap);
        newest = first.second;
        over += u32::from(gap > GAP_LIMIT);
        say!(
            "switch\t{switch}\tcutoffs kept {kept}\trebuild ms {}\tgap ms {} of {}",
            resumed[2],
            gap.as_millis(),
            GAP_LIMIT.as_millis()
        );
        let _ = std::fs::remove_dir_all(std::mem::replace(&mut dir, next));
    }
    say!(
        "switches\t{SWITCHES}\tshown cutoffs not in the log {again}\tlongest gap ms {} of {}\tgaps over it {over}",
        longest.as_millis(),
        GAP_LIMIT.as_millis()
    );
    let _ = std::fs::remove_dir_all(dir);
}

// The same switch with a feed that goes on by itself: the reports of the seconds the taking engine
// spent on the rebuild are not in its log and nobody gives them again. The first engine is killed when its
// log holds cutoff 60 and no later one, so the gap is as long as it says. It has a frame at every cutoff
// after the gap, however long that was. Past 60 s the tracks are new ones: no alert is from before
// the gap, and from ten seconds on every alert that is due is there.
// REQ: OA-REG-035
#[test]
fn a_switch_under_a_live_feed_goes_on_from_the_first_cutoff_after_the_gap() {
    const LAST: u32 = 200;
    let reference = uninterrupted("live-reference", LAST);
    for gap in [2u32, 10, 30, 70] {
        let (a, b) = (
            scratch(&format!("live-a-{gap}")),
            scratch(&format!("live-b-{gap}")),
        );
        let settings = [("OA_SWITCH_LAST", LAST), ("OA_SWITCH_STAND", 60)];
        let mut engine = Engine::start(&a, None, &settings);
        engine.until_held(60);
        engine.0.kill().unwrap();
        engine.0.wait().unwrap();
        let settings = [("OA_SWITCH_LAST", LAST), ("OA_SWITCH_FIRST", 61 + gap)];
        let mut engine = Engine::start(&b, Some(&a), &settings);
        let kept: u32 = engine.next().unwrap()[1].parse().unwrap();
        let (mut run, mut refused) = (Vec::new(), Vec::new());
        while let Some(cells) = engine.next() {
            run.extend(shown(&cells));
            if cells[0] == "refused" {
                refused.push(cells);
            }
        }
        assert!(refused.is_empty(), "{refused:?}");
        let names = |s: &Shown| -> BTreeSet<String> {
            let name = |a: &String| a.split(':').take(3).collect::<Vec<_>>().join(":");
            s.alerts.iter().map(name).collect()
        };
        let mut missing_late = 0;
        let (mut missing, mut late, mut false_seconds, mut false_alerts) =
            (0, BTreeSet::new(), 0, BTreeSet::new());
        for s in &run {
            let (due, here) = (names(&reference[s.second as usize - 1]), names(s));
            missing += due.difference(&here).count();
            if gap <= 60 || s.second >= 71 + gap {
                missing_late += due.difference(&here).count();
            }
            late.extend(due.difference(&here).cloned());
            false_seconds += here.difference(&due).count();
            false_alerts.extend(here.difference(&due).cloned());
        }
        let differ = run
            .iter()
            .filter(|s| s.picture != reference[s.second as usize - 1].picture);
        let differ: Vec<u32> = differ.map(|s| s.second).collect();
        say!(
            "live feed\tgap {gap} s\tcutoffs kept {kept}\tcutoffs whose picture differs {} (last {:?})\talert-seconds missing {missing} of {} alerts, not due {false_seconds} of {} alerts\talerts at the first frame {} against {}",
            differ.len(),
            differ.last(),
            late.len(),
            false_alerts.len(),
            run[0].alerts.len(),
            reference[run[0].second as usize - 1].alerts.len()
        );
        assert_eq!(kept, 60);
        assert_eq!(run.len(), (LAST - 60 - gap) as usize);
        assert_eq!(missing_late, 0, "gap {gap} s: {late:?}");
        let said: Vec<u32> = run.iter().filter(|s| s.lost).map(|s| s.second).collect();
        assert_eq!(said, if gap > 60 { vec![61 + gap] } else { vec![] });
        if gap > 60 {
            let from = i64::from(61 + gap) * SECOND;
            let began = |a: &String| a.split(':').nth(3).unwrap().parse::<i64>().unwrap();
            assert!(run.iter().flat_map(|s| &s.alerts).all(|a| began(a) >= from));
        }
        let _ = std::fs::remove_dir_all(a);
        let _ = std::fs::remove_dir_all(b);
    }
}

// A suppression of an open alert, entered at cutoff 40: the engine is killed while the entry waits for
// its record, or after the display has shown it at the next cutoff and the log holds that cutoff.
#[test]
fn an_acknowledged_alert_over_a_switch() {
    for shown_first in [false, true] {
        let name = |n: &str| scratch(&format!("ack-{n}-{shown_first}"));
        let (a, b) = (name("a"), name("b"));
        let stand = if shown_first { 41 } else { 40 };
        let settings = [
            ("OA_SWITCH_LAST", 60),
            ("OA_SWITCH_ENTRY", 40),
            ("OA_SWITCH_STAND", stand),
        ];
        let suppressed = |s: &Shown| -> usize {
            let mark = format!(":{ACK_SUPPRESSED}");
            s.alerts.iter().filter(|a| a.ends_with(&mark)).count()
        };
        let mut engine = Engine::start(&a, None, &settings);
        let mut before = 0;
        for cells in engine.until_held(stand) {
            if cells[0] != "cutoff" {
                say!("ack\tshown first {shown_first}\t{cells:?}");
            }
            before += shown(&cells).map_or(0, |s| usize::from(suppressed(&s) > 0));
        }
        assert_eq!(before, usize::from(shown_first));
        engine.0.kill().unwrap();
        engine.0.wait().unwrap();
        let mut engine = Engine::start(&b, Some(&a), &settings[..1]);
        let mut with = 0;
        while let Some(cells) = engine.next() {
            if cells[0] != "cutoff" {
                say!("ack\tshown first {shown_first}\tafter the switch {cells:?}");
            }
            with += shown(&cells).map_or(0, |s| usize::from(suppressed(&s) > 0));
        }
        let chain = |dir: &Path| std::fs::read(dir.join("chain")).unwrap_or_default();
        let (old, new) = (chain(&a), chain(&b));
        say!(
            "ack\tshown first {shown_first}\tcutoffs suppressed after the switch {with}\tchain bytes {} then {}",
            old.len(),
            new.len()
        );
        assert!(!old.is_empty() && new.starts_with(&old));
        assert_eq!(with > 0, shown_first);
        let _ = std::fs::remove_dir_all(a);
        let _ = std::fs::remove_dir_all(b);
    }
}

// How the rebuild grows with the session: as many aircraft as the real hour holds at once.
#[test]
#[ignore = "a measurement; run in release"]
fn the_time_of_a_switch_grows_with_the_session() {
    use oa_regional_session::scale_recovery::{measure, replay_child_with};
    use oa_regional_session::scale_run::RunConfig;
    for seconds in [120, 240, 480, 960] {
        let config = RunConfig {
            load: LoadSpec {
                aircraft: 7_264,
                variant: LoadVariant::Conus,
                ..LOAD
            },
            seconds,
            warmup_s: 0,
            render: true,
            msaw: false,
            ca_reference: false,
        };
        let dir = scratch(&format!("rebuild-{seconds}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut spawn = |log: &Path| {
            let began = Instant::now();
            let report = replay_child_with(LoadVariant::Conus, true, log);
            Ok((report, u64::try_from(began.elapsed().as_nanos()).unwrap()))
        };
        let report = measure(&config, &dir, false, &mut spawn).unwrap();
        say!("{}", report.text());
        assert!(report.child.matched);
        let _ = std::fs::remove_dir_all(dir);
    }
}
