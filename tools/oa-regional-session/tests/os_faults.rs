//! The drills of the operating-system fault classes (row w5-05, `docs/design/OS_FAULTS.md`).
//!
//! The engine under test is a child process: this test binary run again with `OA_OS_FAULT_MODE` set,
//! so its `engine_child` test is the engine's main. It runs the real session runtime on the synthetic
//! load, with a real input log on a real file system, and prints one line per cutoff: the state
//! digest and the statuses of the presentation frame. A drill starts it, injects the fault, and
//! reads the lines.
//!
//! A fault is real where an unprivileged user can make it: `kill` of the child (SIGKILL), `ulimit -v`
//! (RLIMIT_AS) for memory, `ulimit -f` (RLIMIT_FSIZE) for a file size limit, a removed or read-only
//! directory for file system errors. A truly full file system and a step of the system clock need
//! root: those are injected at the engine's own seam and the test says so in its name
//! (`seam_injected`). Nothing is signalled but the children this file started, by their handles.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::host_faults::HostWatch;
use oa_regional_session::input_log::{Evidence, LogInput};
use oa_regional_session::input_log_file::{FileLog, RollingConfig};
use oa_regional_session::input_log_recover::resume;
use oa_regional_session::runtime::regional_adaptation_sha256;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SEED: u64 = 20_261_218;
const DEFAULT_SECONDS: u32 = 30;
const MS: u64 = 1_000_000;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_list<T: std::str::FromStr>(name: &str) -> Vec<(u32, T)> {
    env(name)
        .map(|text| {
            text.split(',')
                .filter_map(|pair| {
                    let (at, value) = pair.split_once(':')?;
                    Some((at.parse().ok()?, value.parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The size of this process's address space now, kB, from its own status file.
fn vm_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix(field)?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        })
        .unwrap_or(0)
}

fn hex(bytes: &[u8; 32]) -> String {
    oa_sha256::to_hex(bytes)
}

/// The engine's log. The sync stays beside the step, so no "log behind" record depends on how fast
/// the disk is and two runs of the same load give the same digests (as `scale_recovery::record`).
fn make_log(
    dir: &Path,
    runtime: &oa_regional_session::runtime::RegionalRuntime,
    rolling: Option<u32>,
) -> FileLog {
    let adaptation = regional_adaptation_sha256(runtime);
    let mut log = if let Some(chunk_syncs) = rolling {
        let config = RollingConfig {
            dir: dir.to_path_buf(),
            chunk_syncs,
            keep: 100,
            cap_bytes: u64::MAX,
        };
        FileLog::create_rolling(adaptation, config)
            .expect("rolling log")
            .0
    } else {
        FileLog::create(&dir.join("log"), adaptation).expect("the log")
    };
    log.sync_beside_step();
    log
}

/// The engine: the child's whole life.
#[test]
fn engine_child() {
    let Some(mode) = env("OA_OS_FAULT_MODE") else {
        return;
    };
    let dir = PathBuf::from(env("OA_OS_FAULT_DIR").expect("a directory"));
    let seconds: u32 = env("OA_OS_FAULT_SECONDS").map_or(DEFAULT_SECONDS, |v| v.parse().unwrap());
    let aircraft: usize = env("OA_OS_FAULT_AIRCRAFT").map_or(20, |v| v.parse().unwrap());
    let pace = Duration::from_millis(env("OA_OS_FAULT_PACE_MS").map_or(0, |v| v.parse().unwrap()));
    // The seams: a stall between a cutoff and its frame (the engine was not scheduled), and a step of
    // the wall clock the stamp reads. Neither is the real fault; the real ones are applied outside.
    let stalls: Vec<(u32, u64)> = env_list("OA_OS_FAULT_STALL_MS");
    let steps: Vec<(u32, i64)> = env_list("OA_OS_FAULT_CLOCK_STEP_MS");
    let rolling: Option<u32> = env("OA_OS_FAULT_ROLLING").map(|v| v.parse().unwrap());
    // The panic seam: a panic is made at one cutoff, in the frame loop (`main`), in a thread the
    // engine started (`thread`) or in the log's sync worker (`worker`). A real panic needs a fault
    // in the code; this makes the same panic on purpose. The hook is the product's, unless the drill
    // turns it off to show what a panic does without it.
    let panic_at: Option<(String, u32)> = env("OA_OS_FAULT_PANIC").map(|v| {
        let (place, at) = v.split_once(':').unwrap();
        (place.to_owned(), at.parse().unwrap())
    });
    if env("OA_OS_FAULT_HOOK").as_deref() != Some("0") {
        oa_regional_session::host_faults::install_panic_abort();
    }

    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft,
        variant: LoadVariant::Dense,
    });
    let baseline = vm_kb("VmSize:");
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
    println!(
        "started\tvm_kb\t{}\tbaseline_kb\t{baseline}",
        vm_kb("VmSize:")
    );
    let (mut log, mut watch, first) =
        if mode == "resume" {
            let old = PathBuf::from(env("OA_OS_FAULT_OLD").expect("the old log"));
            let fresh = make_log(&dir, &runtime, rolling);
            let (log, resumed) = resume(&old, None, fresh, &mut runtime).expect("resume");
            println!(
            "resumed\trecords\t{}\tcut_bytes\t{}\tcutoffs\t{}\tstate\t{}\tpanic\t{}\tstopped\t{}",
            resumed.records,
            resumed.cut_bytes,
            resumed.cutoffs,
            resumed.last_state.map_or_else(|| "-".into(), |s| hex(&s)),
            resumed.panic.as_deref().unwrap_or("-").replace('\n', " "),
            resumed.stopped.as_ref().map_or_else(|| "-".into(), |stop| stop.text()),
        );
            let last = resumed.last_stamp.expect("the old log held a cutoff");
            (
                log,
                HostWatch::after_restart(last, resumed.stopped.is_some()),
                u32::try_from(resumed.cutoffs).unwrap() + 1,
            )
        } else {
            (make_log(&dir, &runtime, rolling), HostWatch::new(), 1)
        };

    let origin = Instant::now();
    let mut worker_seam = None;
    let mut offset_ms = 0i64;
    for second in first..=seconds {
        if let Some((_, step)) = steps.iter().find(|(at, _)| *at == second) {
            offset_ms += step;
        }
        if let Some((place, _)) = panic_at.as_ref().filter(|(_, at)| *at == second) {
            match place.as_str() {
                "main" => panic!("seam: the frame loop panicked at cutoff {second}"),
                "thread" => {
                    // Nobody joins it: a thread that dies unseen.
                    std::thread::Builder::new()
                        .name("seam-thread".into())
                        .spawn(|| panic!("seam: a thread panicked"))
                        .unwrap();
                }
                "worker" => {
                    let job: oa_regional_session::durable_sync::SyncJob =
                        Box::new(|| panic!("seam: the sync worker panicked"));
                    let mut worker =
                        oa_regional_session::durable_sync::SyncWriter::start().unwrap();
                    worker.submit(job, 1).unwrap();
                    worker_seam = Some(worker);
                }
                other => panic!("unknown panic seam {other}"),
            }
            // Let the panic happen before the next frame is made.
            std::thread::sleep(Duration::from_millis(300));
        }
        let batch = load.batch(second).expect("batch");
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap())
            .unwrap()
            + offset_ms;
        let stamp = Stamp {
            wall_ms,
            monotonic_ns: u64::try_from(origin.elapsed().as_nanos()).unwrap(),
        };
        for notice in watch.before_cutoff(stamp).into_iter().flatten() {
            log.apply(
                &mut runtime,
                &LogInput::HostNotice {
                    class: notice.class,
                    value: notice.value,
                },
            );
        }
        if let Some((_, ms)) = stalls.iter().find(|(at, _)| *at == second) {
            std::thread::sleep(Duration::from_millis(*ms));
        }
        let applied = log.apply(&mut runtime, &LogInput::Step { batch, stamp });
        let done = u64::try_from(origin.elapsed().as_nanos()).unwrap();
        watch.after_frame(stamp.monotonic_ns, done);
        let state = match &applied.evidence {
            Evidence::Frame { state, .. } => hex(state),
            _ => "-".into(),
        };
        let statuses = runtime
            .presentation_frame()
            .map(|frame| {
                frame
                    .statuses
                    .iter()
                    .map(|s| format!("{}:{}:{}", s.kind, s.subject, s.text.as_str()))
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .unwrap_or_default();
        // The picture's own content, apart from the lines the strip draws about the host: the tracks,
        // their flags and the open conflict alerts. A status changes the drawn pixels and so the state
        // digest while it stands; it never changes these.
        let picture = applied.frame.as_ref().map_or_else(
            || "-".to_owned(),
            |frame| {
                let s = &frame.surveillance;
                hex(&oa_sha256::sha256(
                    format!("{:?}{:?}{:?}", s.tracks, s.flags, s.ca_open).as_bytes(),
                ))
            },
        );
        println!(
            "cutoff\t{second}\t{state}\t{}\t{}\t{picture}\t{statuses}",
            (done - stamp.monotonic_ns) / MS,
            vm_kb("VmSize:")
        );
        if !pace.is_zero() {
            std::thread::sleep(pace);
        }
    }
    if let Some(mut worker) = worker_seam {
        println!("writer\t{:?}", worker.finish().failure);
    }
    let summary = log.finish();
    println!(
        "finished\tvm_kb\t{}\tpeak_kb\t{}\t{}",
        vm_kb("VmSize:"),
        vm_kb("VmPeak:"),
        summary.line()
    );
}

// ---- the parent's side ----

/// A child the drill started; killed and reaped when dropped, by its handle.
struct Engine {
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Limits the shell sets before it becomes the child: `file_blocks` is `ulimit -f` (512-byte
/// blocks in dash) and `address_kb` is `ulimit -v`. SIGXFSZ is ignored so a write past the file
/// size limit fails with EFBIG instead of ending the process; an ignored signal survives `exec`.
#[derive(Clone, Copy, Default)]
struct Limits {
    file_blocks: Option<u64>,
    address_kb: Option<u64>,
}

const SHELL: &str = "trap '' XFSZ; \
    if [ -n \"$OA_ULIMIT_F\" ]; then ulimit -f \"$OA_ULIMIT_F\" || exit 97; fi; \
    if [ -n \"$OA_ULIMIT_V\" ]; then ulimit -v \"$OA_ULIMIT_V\" || exit 98; fi; \
    exec \"$@\"";

/// Held while a program is copied and while a child is forked, so that a fork never holds the copy.
static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-os-faults-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start(mode: &str, dir: &Path, limits: Limits, extra: &[(&str, String)]) -> Engine {
    let mut command = Command::new("sh");
    command
        .args(["-c", SHELL, "sh"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "engine_child", "--nocapture", "--test-threads=1"])
        .env("OA_OS_FAULT_MODE", mode)
        .env("OA_OS_FAULT_DIR", dir)
        .env_remove("OA_ULIMIT_F")
        .env_remove("OA_ULIMIT_V")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(blocks) = limits.file_blocks {
        command.env("OA_ULIMIT_F", blocks.to_string());
    }
    if let Some(kb) = limits.address_kb {
        command.env("OA_ULIMIT_V", kb.to_string());
    }
    for (name, value) in extra {
        command.env(name, value);
    }
    let mut child = {
        let _one_at_a_time = SPAWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        command.spawn().expect("the shell starts")
    };
    let lines = BufReader::new(child.stdout.take().unwrap());
    Engine { child, lines }
}

impl Engine {
    /// The next line the engine printed that is one of its own (tab-separated, first word known).
    fn next(&mut self) -> Option<Vec<String>> {
        loop {
            let mut line = String::new();
            if self.lines.read_line(&mut line).ok()? == 0 {
                return None;
            }
            // The test harness prints its own words before the first line of the test.
            let line = line.strip_prefix("test engine_child ... ").unwrap_or(&line);
            let cells: Vec<String> = line.trim_end().split('\t').map(str::to_owned).collect();
            if matches!(
                cells.first().map(String::as_str),
                Some("started" | "resumed" | "cutoff" | "finished" | "writer")
            ) {
                return Some(cells);
            }
        }
    }

    /// Every line until the engine ends.
    fn all(&mut self) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        while let Some(line) = self.next() {
            out.push(line);
        }
        out
    }

    /// Stops the engine where it is, as one that hangs.
    fn pause(&self) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args(["-STOP", &pid]).status();
        assert!(sent.unwrap().success());
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        let status = self.child.wait().unwrap();
        // Ended by a signal, not by itself.
        assert!(status.code().is_none(), "{status:?}");
    }
}

/// One cutoff of a run: its state digest, its lateness in ms, and the statuses of its frame.
struct Cutoff {
    second: u32,
    state: String,
    took_ms: u64,
    vm_kb: u64,
    picture: String,
    statuses: Vec<(u8, u8, String)>,
}

fn cutoffs(lines: &[Vec<String>]) -> Vec<Cutoff> {
    lines
        .iter()
        .filter(|l| l[0] == "cutoff")
        .map(|l| Cutoff {
            second: l[1].parse().unwrap(),
            state: l[2].clone(),
            took_ms: l[3].parse().unwrap(),
            vm_kb: l[4].parse().unwrap(),
            picture: l[5].clone(),
            statuses: l
                .get(6)
                .map(|s| {
                    s.split('|')
                        .filter(|p| !p.is_empty())
                        .map(|p| {
                            let mut parts = p.splitn(3, ':');
                            (
                                parts.next().unwrap().parse().unwrap(),
                                parts.next().unwrap().parse().unwrap(),
                                parts.next().unwrap().to_owned(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

impl Cutoff {
    fn status(&self, kind: u8, subject: u8) -> Option<&str> {
        self.statuses
            .iter()
            .find(|(k, s, _)| *k == kind && *s == subject)
            .map(|(_, _, text)| text.as_str())
    }
}

/// The tracks, flags and conflict alerts of every cutoff are the reference's: a status about the
/// host or the evidence never changes what the controller is shown of the traffic.
fn same_picture(run: &[Cutoff], reference: &[Cutoff]) {
    for c in run {
        assert_eq!(
            c.picture,
            reference[c.second as usize - 1].picture,
            "cutoff {}",
            c.second
        );
    }
}

/// The full state digest (the drawn scope included) is the reference's at the cutoffs `equal` names
/// and is not at the others: a standing status is drawn as a line, so it moves the pixels.
fn state_digests(run: &[Cutoff], reference: &[Cutoff], equal: impl Fn(u32) -> bool) {
    for c in run {
        let same = c.state == reference[c.second as usize - 1].state;
        assert_eq!(same, equal(c.second), "cutoff {}", c.second);
    }
}

const KIND_LOG_STOPPED: u8 = 11;
const KIND_HOST_FAULT: u8 = 24;

/// The uninterrupted run every drill is compared with: its state digest at each cutoff.
fn reference(name: &str, seconds: u32) -> Vec<Cutoff> {
    let dir = scratch(name);
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[("OA_OS_FAULT_SECONDS", seconds.to_string())],
    );
    let lines = engine.all();
    assert!(
        lines.last().is_some_and(|l| l[0] == "finished"),
        "{lines:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    cutoffs(&lines)
}

fn replay_matches(log: &Path) -> String {
    oa_regional_session::scale_recovery::replay_child_with(LoadVariant::Dense, true, log).answer
}

// ---- process kill ----

// REQ: OA-REG-109
#[test]
fn kill_9_of_the_engine_and_a_restart_from_its_log_reach_the_state_digest_of_an_uninterrupted_run()
{
    const SECONDS: u32 = 100;
    let reference = reference("kill-reference", SECONDS);
    let dir = scratch("kill");
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_PACE_MS", "120".into()),
        ],
    );
    // The real fault: SIGKILL to the engine process the moment it has published its 10th cutoff.
    let mut printed = 0u32;
    while let Some(line) = engine.next() {
        if line[0] == "cutoff" {
            printed = line[1].parse().unwrap();
            if printed == 10 {
                break;
            }
        }
    }
    assert_eq!(printed, 10);
    engine.kill();
    drop(engine);

    // The restarted engine: a new process, the old log, a new directory.
    let again = scratch("kill-again");
    let mut engine = start(
        "resume",
        &again,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_OLD", dir.join("log").display().to_string()),
        ],
    );
    let lines = engine.all();
    let resumed = lines.iter().find(|l| l[0] == "resumed").expect("resumed");
    let kept: u32 = resumed[6].parse().unwrap();
    // The log holds whole cutoffs up to the last the disk took: at most the 10 shown, at least the
    // ones before the writer's lag of a few cutoffs (OA-REG-078).
    assert!((1..=10).contains(&kept), "{resumed:?}");
    // Replay determinism: the rebuilt state at the last logged cutoff is the uninterrupted run's.
    assert_eq!(resumed[8], reference[kept as usize - 1].state);
    // The restarted engine made no frame of its own before the cutoff after the log's last.
    let after = cutoffs(&lines);
    assert_eq!(after.first().unwrap().second, kept + 1);
    assert_eq!(after.last().unwrap().second, SECONDS);
    // The picture is the uninterrupted run's at every cutoff. The full state digest is too, once the
    // restart notice has lapsed (60 s of engine time from the first frame that showed it); while it
    // stands the scope draws one more line, so the digest is not.
    same_picture(&after, &reference);
    state_digests(&after, &reference, |second| second > kept + 60);
    // The display is told the time the picture was absent, from the first frame after the restart,
    // for as long as the notice stands, and then it is not.
    let told = after[0]
        .status(KIND_HOST_FAULT, 0)
        .expect("the restart status");
    assert!(
        told.starts_with("ENGINE RESTARTED - PICTURE ABSENT ")
            && told.ends_with(" S - REPORT TO TECHNICIAN"),
        "{told}"
    );
    let at = |second: u32| after.iter().find(|c| c.second == second).unwrap();
    assert!(at(kept + 60).status(KIND_HOST_FAULT, 0).is_some());
    assert!(at(kept + 61).status(KIND_HOST_FAULT, 0).is_none());
    // No other fault is claimed.
    assert!(after.iter().all(|c| c.status(KIND_HOST_FAULT, 1).is_none()));
    // The evidence log records it: the new log holds the notice and replays, with it, to its own
    // evidence (the same statuses at the same frames).
    let evidence = std::fs::read_to_string(again.join("log.evidence")).unwrap();
    assert!(evidence.contains("host notice 1 "), "no restart record");
    assert_eq!(
        replay_matches(&again.join("log"))
            .split(':')
            .next()
            .unwrap(),
        "replay matches live evidence"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&again);
}

// Derivation: an engine that hangs still has its log, and may go on writing it. One stopped by the system
// (SIGSTOP) keeps the lock, so the standby waits: two seconds are a thousand of its looks. Killed, it lets
// go, and the standby holds every cutoff the engine published with the state digest of the uninterrupted
// run.
// REQ: OA-REG-138
#[test]
fn a_standby_waits_for_an_engine_that_hangs_and_succeeds_one_that_is_killed() {
    let reference = reference("standby-reference", 40);
    let dir = scratch("standby");
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", "40".into()),
            ("OA_OS_FAULT_PACE_MS", "120".into()),
        ],
    );
    let mut published = 0u32;
    while published < 3 {
        let line = engine.next().expect("the engine runs");
        if line[0] == "cutoff" {
            published = line[1].parse().unwrap();
        }
    }
    let (log, own) = (dir.join("log"), dir.join("own"));
    let standby = std::thread::spawn(move || {
        let centre = centre_for(LoadVariant::Dense);
        let runtime = new_runtime(centre, profile_for(true), false).expect("runtime");
        oa_regional_session::standby::follow(runtime, &log, &own)
    });
    while !dir.join("own").join("session.oalog").exists() {
        assert!(!standby.is_finished(), "{:?}", standby.join());
        std::thread::sleep(Duration::from_millis(5));
    }
    engine.pause();
    std::thread::sleep(Duration::from_secs(2));
    assert!(!standby.is_finished());
    engine.kill();
    let followed = standby.join().unwrap().expect("the standby");
    let last = cutoffs(&engine.all())
        .last()
        .map_or(published, |c| c.second);
    assert!(followed.engine_gone && followed.in_step(), "{followed:?}");
    assert!(followed.cutoffs >= u64::from(last) && followed.cutoffs < 40);
    let at = usize::try_from(followed.cutoffs).unwrap() - 1;
    assert_eq!(hex(&followed.last_state.unwrap()), reference[at].state);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- panic ----

/// Runs the engine until `place` panics at cutoff `at`, and reports how the process ended: the
/// cutoffs it made after the panic, its exit status, and whether a signal ended it.
fn panicked(
    dir: &Path,
    place: &str,
    at: u32,
    hook: bool,
    seconds: u32,
) -> (Vec<Vec<String>>, std::process::ExitStatus) {
    let mut engine = start(
        "run",
        dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", seconds.to_string()),
            ("OA_OS_FAULT_PACE_MS", "60".into()),
            ("OA_OS_FAULT_PANIC", format!("{place}:{at}")),
            ("OA_OS_FAULT_HOOK", if hook { "1" } else { "0" }.into()),
        ],
    );
    let lines = engine.all();
    let status = engine.child.wait().unwrap();
    (lines, status)
}

// REQ: OA-REG-114
#[test]
fn a_seam_injected_panic_in_the_frame_loop_ends_the_process_and_the_restart_resumes_as_after_kill()
{
    use std::os::unix::process::ExitStatusExt;
    const SECONDS: u32 = 40;
    let reference = reference("panic-reference", SECONDS);
    let dir = scratch("panic-main");
    let (lines, status) = panicked(&dir, "main", 12, true, SECONDS);
    // The whole process ended, by the hook's abort, before the cutoff it was at made its frame.
    assert_eq!(status.signal(), Some(6), "{status:?}");
    let made = cutoffs(&lines);
    assert_eq!(made.last().unwrap().second, 11);
    assert!(lines.iter().all(|l| l[0] != "finished"));
    // Its reason is in a file beside the log, written before the end.
    let reason = std::fs::read_to_string(dir.join("log.panic")).unwrap();
    assert!(
        reason.contains("panic in thread")
            && reason.contains("seam: the frame loop panicked at cutoff 12"),
        "{reason}"
    );
    // The restart resumes from the log as it does after kill -9, and reads the reason back.
    let again = scratch("panic-main-again");
    let mut engine = start(
        "resume",
        &again,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_OLD", dir.join("log").display().to_string()),
        ],
    );
    let resumed_lines = engine.all();
    let resumed = resumed_lines
        .iter()
        .find(|l| l[0] == "resumed")
        .expect("resumed");
    assert!(
        resumed[10].contains("seam: the frame loop panicked"),
        "{resumed:?}"
    );
    let kept: u32 = resumed[6].parse().unwrap();
    assert!((1..=11).contains(&kept), "{resumed:?}");
    assert_eq!(resumed[8], reference[kept as usize - 1].state);
    let after = cutoffs(&resumed_lines);
    assert_eq!(after.last().unwrap().second, SECONDS);
    same_picture(&after, &reference);
    state_digests(&after, &reference, |second| second > kept + 60);
    assert!(after[0].status(KIND_HOST_FAULT, 0).is_some());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&again);
}

// REQ: OA-REG-114
#[test]
fn a_seam_injected_panic_in_another_thread_or_the_sync_worker_ends_the_process_too() {
    use std::os::unix::process::ExitStatusExt;
    for place in ["thread", "worker"] {
        let dir = scratch(&format!("panic-{place}"));
        let (lines, status) = panicked(&dir, place, 8, true, 40);
        assert_eq!(status.signal(), Some(6), "{place}: {status:?}");
        // It ended at the cutoff the panic was made at: no frame after it.
        assert_eq!(cutoffs(&lines).last().unwrap().second, 7, "{place}");
        let reason = std::fs::read_to_string(dir.join("log.panic")).unwrap();
        assert!(reason.contains("seam:"), "{place}: {reason}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// REQ: OA-REG-114
#[test]
fn without_the_hook_a_thread_panic_leaves_the_process_running_on_a_dead_thread() {
    // What the session did before the hook: the baseline the rule is made against. The process
    // finishes all of its cutoffs and exits cleanly, and the dead thread is told to nobody; a panic
    // in the sync worker is caught and becomes a log stop the picture goes on past.
    let dir = scratch("panic-nohook");
    let (lines, status) = panicked(&dir, "thread", 8, false, 20);
    assert!(status.success(), "{status:?}");
    assert_eq!(cutoffs(&lines).last().unwrap().second, 20);
    assert!(!dir.join("log.panic").exists());
    let dir = scratch("panic-nohook-worker");
    let (lines, status) = panicked(&dir, "worker", 8, false, 20);
    assert!(status.success(), "{status:?}");
    let writer = lines
        .iter()
        .find(|l| l[0] == "writer")
        .expect("the worker's end");
    assert!(writer[1].contains("sync worker panicked"), "{writer:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-111
/// Thread starvation by real load: `OA_OS_FAULT_SPINNERS` busy loops, each a shell process this test
/// starts and kills by its handle, run beside the engine. Not run by default, since it takes every core
/// of the machine; run it by hand with `--ignored --nocapture` when nothing else is running. It prints
/// the cutoffs, how many were late, the worst lateness and the shortest margin, and checks that every
/// frame later than its deadline was published late and no on-time run was.
#[test]
#[ignore = "takes every core of the machine; run by hand"]
fn real_cpu_spinners_make_late_frames_detected_and_published() {
    let spinners: usize = std::env::var("OA_OS_FAULT_SPINNERS")
        .ok()
        .map_or(16, |v| v.parse().unwrap());
    let aircraft = std::env::var("OA_OS_FAULT_AIRCRAFT").unwrap_or_else(|_| "2000".into());
    let mut loops: Vec<std::process::Child> = (0..spinners)
        .map(|_| {
            Command::new("sh")
                .args(["-c", "while :; do :; done"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    let dir = scratch("spinners");
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", "60".into()),
            ("OA_OS_FAULT_AIRCRAFT", aircraft),
        ],
    );
    let lines = engine.all();
    for child in &mut loops {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let made = cutoffs(&lines);
    let late: Vec<&Cutoff> = made.iter().filter(|c| c.took_ms >= 1000).collect();
    let worst = made.iter().map(|c| c.took_ms).max().unwrap_or(0);
    let margin = made
        .iter()
        .map(|c| 1000i64 - c.took_ms as i64)
        .min()
        .unwrap_or(0);
    eprintln!(
        "spinners {spinners}: cutoffs {} late {} worst {worst} ms shortest margin {margin} ms",
        made.len(),
        late.len()
    );
    // Every late frame is followed, from the next frame, by the status, and it clears after three on time.
    for (at, cutoff) in made.iter().enumerate() {
        if cutoff.took_ms >= 1000 {
            let next = &made[(at + 1).min(made.len() - 1)];
            assert!(
                at + 1 == made.len() || next.status(KIND_HOST_FAULT, 2).is_some(),
                "cutoff {} was late and the next frame does not say so",
                cutoff.second
            );
        }
    }
    if late.is_empty() {
        assert!(made.iter().all(|c| c.status(KIND_HOST_FAULT, 2).is_none()));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- memory ----

/// The session program, copied: the build's own file has a second name in `deps/`, which the
/// session refuses to hash for its provenance.
fn session_binary(dir: &Path) -> PathBuf {
    let copy = dir.join("oa-regional-session");
    // A process forked while the copy is open for writing holds it, and the program then cannot be run
    // ("Text file busy"): no test forks while it is copied.
    let _one_at_a_time = SPAWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &copy).unwrap();
    copy
}

// REQ: OA-REG-112
#[test]
fn a_start_that_cannot_reserve_its_tables_is_refused_with_its_reason_not_aborted() {
    let dir = scratch("memory-start");
    // The guard refuses an input with two names: the example is copied.
    let input = dir.join("input.tsv");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let binary = session_binary(&dir);
    // The real fault: RLIMIT_AS of 64 MiB, for a profile that reserves about 121 MiB.
    let run = |limit_kb: Option<u64>, out: &str| {
        let mut command = Command::new("sh");
        command
            .args(["-c", SHELL, "sh"])
            .arg(&binary)
            .args(["run", "--input"])
            .arg(&input)
            .args(["--synthetic-model", "--out"])
            .arg(dir.join(out))
            .arg("--entry-audit")
            .arg(dir.join(format!("{out}.audit")))
            .env_remove("OA_ULIMIT_F")
            .env_remove("OA_ULIMIT_V");
        if let Some(kb) = limit_kb {
            command.env("OA_ULIMIT_V", kb.to_string());
        }
        command.output().unwrap()
    };
    let refused = run(Some(64 * 1024), "refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("START REFUSED: CANNOT RESERVE ")
            && stderr.contains("FOR 12288 TRACKS")
            && stderr.contains("the process may map 67108864 bytes")
            && stderr.contains("REPORT TO TECHNICIAN"),
        "{stderr}"
    );
    // No frame was admitted: nothing of the run is on disk.
    assert!(!dir.join("refused").join("COMPLETE").exists());
    // The same command with no limit runs.
    let ran = run(None, "ran");
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert!(dir.join("ran").join("COMPLETE").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-112
#[test]
fn nothing_is_reserved_after_the_first_frame_and_a_run_held_to_its_own_peak_finishes() {
    const SECONDS: u32 = 20;
    let reference = reference("memory-reference", SECONDS);
    let dir = scratch("memory-peak");
    let mut free = start(
        "run",
        &dir,
        Limits::default(),
        &[("OA_OS_FAULT_SECONDS", SECONDS.to_string())],
    );
    let lines = free.all();
    let started = &lines[0];
    let baseline: u64 = started[4].parse().unwrap();
    let after_start: u64 = started[2].parse().unwrap();
    let run = cutoffs(&lines);
    let finished = lines.last().unwrap();
    let peak: u64 = finished[4].parse().unwrap();
    println!(
        "address space kB: before the runtime {baseline}, after the start {after_start}, after the first frame {}, at the end {}, peak {peak}",
        run[0].vm_kb,
        run.last().unwrap().vm_kb
    );
    // The first frame still reserves what the start line did not (the presentation tables, the log
    // writer): that is why the start probe asks for the whole growth, not the tables alone.
    assert!(run[0].vm_kb > after_start);
    let grown = (run[0].vm_kb - baseline) * 1024;
    let probe = 12_288 * oa_regional_session::memory_guard::START_BYTES_PER_TRACK as u64;
    assert!(
        grown <= probe,
        "the run maps {grown} bytes, the probe asks {probe}"
    );
    // After the first frame the address space does not change by a page, in any later frame.
    assert!(
        run.iter().all(|c| c.vm_kb == run[0].vm_kb),
        "a frame mapped memory"
    );

    // The real fault: the same run under RLIMIT_AS of its own peak plus 2 MiB, so any further
    // growth fails at once. It finishes every cutoff, with the same picture.
    let held = scratch("memory-held");
    let mut engine = start(
        "run",
        &held,
        Limits {
            address_kb: Some(peak + 2048),
            ..Limits::default()
        },
        &[("OA_OS_FAULT_SECONDS", SECONDS.to_string())],
    );
    let lines = engine.all();
    assert!(
        lines.last().is_some_and(|l| l[0] == "finished"),
        "{lines:?}"
    );
    let run = cutoffs(&lines);
    assert_eq!(run.len(), SECONDS as usize);
    for c in &run {
        assert_eq!(c.state, reference[c.second as usize - 1].state);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&held);
}

// ---- disk full and file system errors ----

// REQ: OA-REG-078, OA-REG-113
#[test]
fn a_file_size_limit_stops_the_log_and_not_the_picture_and_the_display_is_told() {
    const SECONDS: u32 = 30;
    let reference = reference("fsize-reference", SECONDS);
    let dir = scratch("fsize");
    // The real fault: RLIMIT_FSIZE of 12 KiB (24 blocks of 512 bytes), so a write past it fails
    // with EFBIG, as a full disk fails with ENOSPC: a write that cannot be made.
    let mut engine = start(
        "run",
        &dir,
        Limits {
            file_blocks: Some(24),
            ..Limits::default()
        },
        &[("OA_OS_FAULT_SECONDS", SECONDS.to_string())],
    );
    let lines = engine.all();
    let finished = lines.last().unwrap();
    assert_eq!(finished[0], "finished", "{lines:?}");
    assert!(
        finished.last().unwrap().contains("INPUT LOG STOPPED"),
        "{finished:?}"
    );
    let run = cutoffs(&lines);
    // The picture is the uninterrupted run's, every cutoff: the fault changed nothing it shows.
    assert_eq!(run.len(), SECONDS as usize);
    same_picture(&run, &reference);
    // The display is told: kind 11 from the cutoff after the log stopped, counting what went
    // unlogged, and not before.
    let stopped_at = run
        .iter()
        .position(|c| c.status(KIND_LOG_STOPPED, 0).is_some())
        .expect("the strip says the log stopped");
    assert!(stopped_at > 0 && stopped_at < run.len() - 1, "{stopped_at}");
    assert!(run[..stopped_at]
        .iter()
        .all(|c| c.statuses.iter().all(|s| s.0 != KIND_LOG_STOPPED)));
    let text = run.last().unwrap().status(KIND_LOG_STOPPED, 0).unwrap();
    assert!(text.starts_with("INPUT LOG STOPPED "), "{text}");
    // The whole state, the strip's line drawn, is the reference's up to that cutoff and not after.
    let first = run[stopped_at].second;
    state_digests(&run, &reference, |second| second < first);
    // What the log holds is a valid prefix, and the evidence says where and why it stopped.
    let recovery =
        oa_regional_session::input_log_recover::recover_log_file(&dir.join("log")).unwrap();
    assert!(recovery.records > 0);
    let evidence = std::fs::read_to_string(dir.join("log.evidence")).unwrap();
    assert!(
        evidence.contains("stop") || evidence.contains("unlogged"),
        "{evidence}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-078, OA-REG-109
#[test]
fn a_process_killed_after_its_log_stopped_leaves_the_stop_on_disk_and_the_restart_reads_it() {
    const SECONDS: u32 = 200;
    let dir = scratch("stopped-kill");
    // The real faults: a file size limit of 12 KiB stops the log, and SIGKILL ends the engine ten
    // cutoffs after the display was told, with nothing closed.
    let mut engine = start(
        "run",
        &dir,
        Limits {
            file_blocks: Some(24),
            ..Limits::default()
        },
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_PACE_MS", "100".into()),
        ],
    );
    let (mut told, mut printed) = (None, 0);
    while let Some(line) = engine.next() {
        if let Some(cutoff) = cutoffs(std::slice::from_ref(&line)).first() {
            printed = cutoff.second;
            if cutoff.status(KIND_LOG_STOPPED, 0).is_some() {
                told.get_or_insert(printed);
            }
            if told.is_some_and(|at| printed >= at + 10) {
                break;
            }
        }
    }
    let told = told.expect("the log stopped");
    assert!(printed < SECONDS, "the engine is running");
    engine.kill();
    drop(engine);
    let log = dir.join("log");
    let stop = oa_regional_session::log_stop::known(&log).expect("the stop is on disk");
    assert!(dir.join("log.stopped").exists());
    assert!(stop.reason.contains("File too large"), "{}", stop.reason);
    assert!(stop.records.is_some() && stop.at_ns.is_some(), "{stop:?}");
    assert_eq!(
        stop.unlogged, None,
        "a killed run counts nothing for its reader"
    );

    let again = scratch("stopped-kill-again");
    let mut engine = start(
        "resume",
        &again,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", (told + 5).to_string()),
            ("OA_OS_FAULT_OLD", log.display().to_string()),
        ],
    );
    let lines = engine.all();
    let resumed = lines.iter().find(|l| l[0] == "resumed").expect("resumed");
    let kept: u32 = resumed[6].parse().unwrap();
    assert!(kept < told, "rebuilt to the stop: {resumed:?}");
    assert!(
        resumed[12].starts_with("INPUT LOG STOPPED AT "),
        "{resumed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&again);
}

// REQ: OA-REG-078, OA-REG-113
#[test]
fn removing_the_log_directory_under_the_run_stops_the_log_and_says_so() {
    const SECONDS: u32 = 20;
    let reference = reference("removed-reference", SECONDS);
    let dir = scratch("removed");
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_PACE_MS", "100".into()),
        ],
    );
    let mut lines = Vec::new();
    while let Some(line) = engine.next() {
        let at: u32 = if line[0] == "cutoff" {
            line[1].parse().unwrap()
        } else {
            0
        };
        lines.push(line);
        if at == 6 {
            // The real fault: the directory the log and its evidence are in is removed.
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
    let finished = lines.last().unwrap();
    assert_eq!(finished[0], "finished", "{lines:?}");
    assert!(
        finished.last().unwrap().contains("INPUT LOG STOPPED"),
        "{finished:?}"
    );
    assert!(finished.last().unwrap().contains("removed"), "{finished:?}");
    let run = cutoffs(&lines);
    same_picture(&run, &reference);
    let at = run
        .iter()
        .position(|c| c.status(KIND_LOG_STOPPED, 0).is_some())
        .expect("told");
    assert!(
        run[at].second > 6 && run[at].second <= 10,
        "{}",
        run[at].second
    );
}

// REQ: OA-REG-078, OA-REG-113
#[test]
fn a_directory_made_read_only_under_a_rolling_log_stops_the_log_at_its_next_chunk() {
    use std::os::unix::fs::PermissionsExt;
    const SECONDS: u32 = 20;
    let reference = reference("readonly-reference", SECONDS);
    let dir = scratch("readonly");
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_PACE_MS", "100".into()),
            ("OA_OS_FAULT_ROLLING", "3".into()),
        ],
    );
    let mut lines = Vec::new();
    while let Some(line) = engine.next() {
        let at: u32 = if line[0] == "cutoff" {
            line[1].parse().unwrap()
        } else {
            0
        };
        lines.push(line);
        if at == 5 {
            // The real fault: no new file can be made in the directory.
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let finished = lines.last().unwrap();
    assert_eq!(finished[0], "finished", "{lines:?}");
    let run = cutoffs(&lines);
    same_picture(&run, &reference);
    assert!(
        run.iter().any(|c| c.status(KIND_LOG_STOPPED, 0).is_some()),
        "{finished:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A sink whose file system is full: it takes `budget` bytes and then every write and sync fails with
/// ENOSPC (os error 28), as a full file system fails them. Not a real full file system, which needs
/// root to make: this is the engine's own write seam.
struct FullSink {
    bytes: Vec<u8>,
    budget: usize,
}

impl std::io::Write for FullSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.budget == 0 {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        let taken = buf.len().min(self.budget);
        self.budget -= taken;
        self.bytes.extend_from_slice(&buf[..taken]);
        Ok(taken)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl oa_regional_session::input_log::Durable for FullSink {
    fn make_durable(&mut self) -> std::io::Result<()> {
        if self.budget == 0 {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        Ok(())
    }
}

// REQ: OA-REG-078, OA-REG-113
#[test]
fn a_seam_injected_full_file_system_stops_the_log_names_enospc_and_keeps_the_picture() {
    use oa_regional_session::input_log::SessionLog;
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let steps = |second: u32| LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: Stamp {
            wall_ms: 1_700_000_000_000 + i64::from(second) * 1000,
            monotonic_ns: u64::from(second) * 1_000_000_000,
        },
    };
    let fresh = || new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).unwrap();
    // The uninterrupted run: its picture at each of eight cutoffs.
    let mut whole = fresh();
    let mut reference = Vec::new();
    for second in 1..=8 {
        let applied = oa_regional_session::input_log::apply_input(&mut whole, &steps(second));
        let s = &applied.frame.unwrap().surveillance;
        reference.push(format!("{:?}{:?}{:?}", s.tracks, s.flags, s.ca_open));
    }
    // The same eight cutoffs into a log whose file system is full after 3,000 bytes.
    let mut runtime = fresh();
    let adaptation = regional_adaptation_sha256(&runtime);
    let sink = FullSink {
        bytes: Vec::new(),
        budget: 3_000,
    };
    let mut session = SessionLog::durable(adaptation, sink, u64::MAX, u64::MAX).unwrap();
    let mut told = Vec::new();
    for second in 1..=8 {
        let applied = session.apply_live(&mut runtime, &steps(second));
        let s = &applied.frame.unwrap().surveillance;
        assert_eq!(
            format!("{:?}{:?}{:?}", s.tracks, s.flags, s.ca_open),
            reference[second as usize - 1],
            "cutoff {second}"
        );
        told.push(
            runtime
                .presentation_frame()
                .unwrap()
                .statuses
                .iter()
                .find(|s| s.kind == KIND_LOG_STOPPED)
                .map(|s| s.text.as_str().to_owned()),
        );
    }
    let stop = session.stop().expect("the log stopped");
    assert!(
        stop.reason.contains("os error 28") || stop.reason.contains("space"),
        "{}",
        stop.reason
    );
    // The display is told from the cutoff after the stop, counting what is not logged.
    let at = told.iter().position(Option::is_some).expect("told");
    assert!(at > 0 && at < 7, "{at}");
    assert!(told[..at].iter().all(Option::is_none));
    assert!(told[7]
        .as_deref()
        .unwrap()
        .starts_with("INPUT LOG STOPPED "));
    assert!(session.unlogged() > 0);
}

// ---- clock jump ----

// REQ: OA-REG-110
#[test]
fn a_seam_injected_wall_clock_step_changes_no_state_and_is_published_and_logged() {
    const SECONDS: u32 = 170;
    let reference = reference("clock-reference", SECONDS);
    let dir = scratch("clock");
    // Not the real fault (the system clock cannot be set without root): the wall time the engine's
    // stamp reads is stepped forward an hour at cutoff 8 and back two hours at cutoff 100.
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_CLOCK_STEP_MS", "8:3600000,100:-7200000".into()),
        ],
    );
    let lines = engine.all();
    assert_eq!(lines.last().unwrap()[0], "finished");
    let run = cutoffs(&lines);
    // No alert, coast or age follows the host clock: the picture is the reference's at every
    // cutoff, and so is the whole state digest wherever no notice stands (each stands 60 s).
    same_picture(&run, &reference);
    state_digests(&run, &reference, |s| {
        s < 8 || (68..100).contains(&s) || s >= 160
    });
    let forward = run[7].status(KIND_HOST_FAULT, 1).expect("told at once");
    assert!(
        forward.starts_with("HOST CLOCK STEPPED FORWARD 3600.0 S - LOG TIMES NOT RELIABLE"),
        "{forward}"
    );
    assert!(run[6].status(KIND_HOST_FAULT, 1).is_none());
    assert!(run[66].status(KIND_HOST_FAULT, 1).is_some());
    assert!(run[67].status(KIND_HOST_FAULT, 1).is_none());
    let back = run[99].status(KIND_HOST_FAULT, 1).unwrap();
    assert!(
        back.starts_with("HOST CLOCK STEPPED BACK 7200.0 S"),
        "{back}"
    );
    assert!(run[158].status(KIND_HOST_FAULT, 1).is_some());
    assert!(run[159].status(KIND_HOST_FAULT, 1).is_none());
    // The picture's statuses of every other kind are the reference's: the step is the only one.
    assert!(run.iter().all(|c| c.status(KIND_HOST_FAULT, 0).is_none()));
    let evidence = std::fs::read_to_string(dir.join("log.evidence")).unwrap();
    assert!(evidence.contains("host notice 2 3600000"), "{evidence}");
    assert!(evidence.contains("host notice 2 -7200000"));
    assert_eq!(
        replay_matches(&dir.join("log")).split(':').next().unwrap(),
        "replay matches live evidence"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- thread starvation ----

// REQ: OA-REG-111
#[test]
fn a_seam_injected_stall_makes_the_frame_late_and_the_display_is_told_until_it_catches_up() {
    const SECONDS: u32 = 16;
    let reference = reference("stall-reference", SECONDS);
    let dir = scratch("stall");
    // Not real starvation (the spinner drill below is): the engine sleeps 1.35 s between the receipt
    // cutoff and its frame at cutoffs 5 and 6, so each frame is about 0.36 s past its 1 s deadline,
    // published as 400 ms (steps of 100 ms, rounded up).
    let mut engine = start(
        "run",
        &dir,
        Limits::default(),
        &[
            ("OA_OS_FAULT_SECONDS", SECONDS.to_string()),
            ("OA_OS_FAULT_STALL_MS", "5:1350,6:1350".into()),
        ],
    );
    let lines = engine.all();
    let run = cutoffs(&lines);
    same_picture(&run, &reference);
    state_digests(&run, &reference, |s| !(6..=9).contains(&s));
    // The late frame is published as soon as the next cutoff can carry the record: cutoff 6 says
    // it, still late; it stands through the three on-time frames after the last late one.
    assert!(
        run[4].status(KIND_HOST_FAULT, 2).is_none(),
        "the late frame cannot say so itself"
    );
    let late = run[5].status(KIND_HOST_FAULT, 2).expect("told");
    // About 350 ms past the deadline, which is 400 ms in steps of 100; the host is never quiet, so any
    // jitter the load adds moves it up by whole steps, and the text says what was measured.
    let ms: u64 = late
        .strip_prefix("PICTURE LATE ")
        .and_then(|t| t.strip_suffix(" MS - REPORT TO TECHNICIAN"))
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| panic!("{late}"));
    assert!((400..=1000).contains(&ms) && ms % 100 == 0, "{late}");
    assert!(run[6].status(KIND_HOST_FAULT, 2).is_some());
    assert!(run[8].status(KIND_HOST_FAULT, 2).is_some());
    assert!(
        run[9].status(KIND_HOST_FAULT, 2).is_none(),
        "cleared three on-time frames after"
    );
    let evidence = std::fs::read_to_string(dir.join("log.evidence")).unwrap();
    assert!(
        evidence.contains(&format!("host notice 3 {ms}")) && evidence.contains("host notice 3 0")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
