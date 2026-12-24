//! A session's log on a disk that answers every call and is slow at each (OA-REG-115): what a burst
//! of audit rows costs it, and how slow a disk it keeps up with.

use super::*;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

/// Which calls of the disk are slow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slow {
    /// Every write and every sync.
    EveryCall,
    /// The syncs, as on a disk whose writes go to the machine's memory.
    Syncs,
}

/// The calls the writers made on the files of a session, by the name of the operation.
type Calls = Arc<Mutex<BTreeMap<String, u64>>>;

/// Makes each call on the files of `live` take `time` more, and counts them.
fn slow_down(live: &Live, slow: Slow, time: Duration) -> Calls {
    slow_down_in(&live.dir, slow, time)
}

/// As [`slow_down`], for the files in `dir`.
fn slow_down_in(dir: &std::path::Path, slow: Slow, time: Duration) -> Calls {
    let calls = Calls::default();
    let counted = Arc::clone(&calls);
    crate::step_io::set_call_hook(
        dir,
        Arc::new(move |label| {
            *counted.lock().unwrap().entry(label.to_owned()).or_insert(0) += 1;
            if slow == Slow::EveryCall || label.ends_with("-sync") {
                std::thread::sleep(time);
            }
        }),
    );
    calls
}

/// The syncs among `calls`.
fn syncs(calls: &Calls) -> u64 {
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(label, _)| label.ends_with("-sync"))
        .map(|(_, count)| *count)
        .sum()
}

/// Whether the text of what a command came to is a refusal.
fn is_refusal(text: &str) -> bool {
    text.contains("refused") || text.contains("REFUSED") || text.contains("REPORT")
}

/// What the console's loop saw over a run in real time.
#[derive(Debug, Default)]
struct Seen {
    /// The latest a step ended after the time it was due, the waits of the steps before it included.
    late: Duration,
    /// The first second whose frame said the log was behind.
    behind_at: Option<u32>,
    /// The second the log stopped in, and why.
    stopped: Option<(u32, String)>,
    /// The commands that took effect and the ones that were refused.
    accepted: u32,
    refused: u32,
    /// The longest a command waited for what it came to.
    waited: Duration,
}

/// The console's loop in real time: a step each second for `seconds`, and between them a wait on
/// the writers' wake. A step in which `burst` is true has `rows` refused commands, and a range
/// change is entered behind it.
fn console_loop(live: &mut Live, seconds: u32, rows: usize, burst: impl Fn(u32) -> bool) -> Seen {
    let mut seen = Seen::default();
    let mut entered: Vec<(u64, Instant)> = Vec::new();
    let began = Instant::now();
    for second in 0..seconds {
        let at = began + Duration::from_secs(u64::from(second));
        loop {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if live.log.wait_for_entries(&mut live.rt, left) {
                live.log.settle_due(&mut live.rt);
            }
            for (ticket, text) in live.log.take_resolutions() {
                let Some(i) = entered.iter().position(|(known, _)| *known == ticket) else {
                    continue;
                };
                seen.waited = seen.waited.max(entered.remove(i).1.elapsed());
                if is_refusal(&text) {
                    seen.refused += 1;
                } else {
                    seen.accepted += 1;
                }
            }
        }
        if burst(second) {
            live.refused_commands(rows);
            let nm = if live.range() == 90 { 60 } else { 90 };
            let applied = live.view(crate::liveview::ViewRequest::Range { nm });
            if let crate::input_log::Outcome::EntryWaiting(ticket) = applied.outcome {
                entered.push((ticket, Instant::now()));
            }
        } else {
            live.step(SECOND, Vec::new());
        }
        seen.late = seen.late.max(at.elapsed());
        if seen.behind_at.is_none() && crate::runtime::regional_log_behind(&live.rt).is_some() {
            seen.behind_at = Some(second);
        }
        if seen.stopped.is_none() {
            seen.stopped = live
                .log
                .session
                .stop()
                .map(|stop| (second, stop.reason.clone()));
        }
    }
    seen
}

/// A line of a measurement, past the capture of the test's output.
fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "MEASURED {line}");
}

/// One run of [`console_loop`] on a disk made slow, as the console drives its log, and its line.
fn measure(name: &str, slow: Slow, time: Duration, seconds: u32, rows: usize, every: u32) {
    let mut live = Live::start_alerts(name, None, None, &[("audit-sync", Duration::ZERO)]);
    live.log.set_pacing(crate::durable_sync::Pacing::Paced);
    let calls = slow_down(&live, slow, time);
    let seen = console_loop(&mut live, seconds, rows, |second| second % every == 1);
    let (made, by_name) = (syncs(&calls), calls.lock().unwrap().clone());
    let closing = Instant::now();
    let (summary, dir) = live.finish();
    say(&format!(
        "{name}: {slow:?} {time:?}, {seconds} s, {rows} rows every {every} s: syncs {made}, \
         calls {by_name:?}, {seen:?}, close {:?}, {:?}, end {}",
        closing.elapsed(),
        summary.durable.as_ref().map(|durable| durable.behind),
        summary.line()
    ));
    let _ = std::fs::remove_dir_all(dir);
}

// Measurements in real time, not checks: `cargo test -p oa-regional-session --lib -- --ignored
// measured_`. One burst of 200 rows, then the steps go on for 30 s.
#[test]
#[ignore = "measurement in real time"]
fn measured_burst_of_200_rows_with_every_call_at_300_ms() {
    let call = Duration::from_millis(300);
    measure("burst-call", Slow::EveryCall, call, 32, 200, 1000);
    measure("burst-sync", Slow::Syncs, call, 32, 200, 1000);
}

#[test]
#[ignore = "measurement in real time"]
fn measured_disks_of_four_speeds() {
    for slow in [Slow::EveryCall, Slow::Syncs] {
        for ms in [100, 300, 1_000, 3_000] {
            let name = format!("speed-{ms}");
            measure(&name, slow, Duration::from_millis(ms), 60, 16, 10);
        }
    }
}

// ---- the same loop on a clock of its own ----

/// Nanoseconds of a clock that moves only when a test moves it.
type Ns = u64;

const VIRTUAL_SECOND: Ns = 1_000_000_000;

/// How long an entry waits for its record on this clock: the engine's own limit.
const ENTRY_LIMIT: Ns = crate::entry_pending::ENTRY_RECORD_LIMIT_NS as Ns;

/// What the gate of a [`Clocked`] disk holds and counts.
#[derive(Debug, Default)]
struct Gate {
    /// The slow calls begun, and the calls that may end.
    begun: u64,
    may: u64,
    syncs: u64,
    /// The last mark the writer reached: it is behind everything handed over before it.
    mark: u64,
}

/// A session on a disk whose every slow call takes the same time of a virtual clock. The writer is
/// held at each call until the clock reaches its end, and the loop acts only while the writer is
/// held or has nothing to do, so what happens does not depend on the machine.
struct Clocked {
    live: Live,
    gate: Arc<(Mutex<Gate>, std::sync::Condvar)>,
    call: Ns,
    /// The steps made.
    seconds: u64,
    now: Ns,
    /// The end of the call the writer is held at.
    ends: Option<Ns>,
    next_step: Ns,
    marks: u64,
    /// The commands entered, with the time of each, and the longest a command waited.
    entered: Vec<(u64, Ns)>,
    waited: Ns,
    refused: u32,
}

impl Clocked {
    fn start(name: &str, slow: Slow, call: Ns, pacing: crate::durable_sync::Pacing) -> Self {
        let mut live = Live::start_alerts(name, None, None, &[("audit-sync", Duration::ZERO)]);
        live.log.set_pacing(pacing);
        // The limit of an entry is this clock's, met in `advance`, and not the machine's.
        live.log
            .session
            .set_entry_limit(Duration::from_secs(24 * 3600));
        live.wait_until_idle();
        let gate = Arc::new((Mutex::new(Gate::default()), std::sync::Condvar::new()));
        let theirs = Arc::clone(&gate);
        crate::step_io::set_call_hook(
            &live.dir,
            Arc::new(move |label| {
                if slow == Slow::Syncs && !label.ends_with("-sync") {
                    return;
                }
                let (state, changed) = &*theirs;
                let mut state = state.lock().unwrap();
                state.begun += 1;
                state.syncs += u64::from(label.ends_with("-sync"));
                let call = state.begun;
                changed.notify_all();
                drop(
                    changed
                        .wait_timeout_while(state, GATE_WAIT, |gate| gate.may < call)
                        .unwrap(),
                );
            }),
        );
        Self {
            live,
            gate,
            call,
            seconds: 0,
            now: 0,
            ends: None,
            next_step: VIRTUAL_SECOND,
            marks: 0,
            entered: Vec::new(),
            waited: 0,
            refused: 0,
        }
    }

    /// Marks the end of what the writer has been handed, so that it is known to be idle.
    fn mark(&mut self) {
        self.marks += 1;
        let (mark, gate) = (self.marks, Arc::clone(&self.gate));
        let job = Box::new(move || {
            let (state, changed) = &*gate;
            state.lock().unwrap().mark = mark;
            changed.notify_all();
            Ok(())
        });
        let _ = self.live.log.session.write_behind(job, 0);
    }

    /// Waits until the writer is held at a call or has done all it was handed; says which.
    fn held(&self) -> bool {
        let (state, changed) = &*self.gate;
        let (state, _) = changed
            .wait_timeout_while(state.lock().unwrap(), GATE_WAIT, |gate| {
                gate.begun == gate.may && gate.mark < self.marks
            })
            .unwrap();
        assert!(
            state.begun > state.may || state.mark == self.marks,
            "the writer is neither at a call nor done"
        );
        state.begun > state.may
    }

    /// The loop looks at the entries and notes what each came to.
    fn look(&mut self) {
        if self.live.log.entries_due(&mut self.live.rt) {
            self.live.log.settle_due(&mut self.live.rt);
            self.mark();
        }
        for (ticket, text) in self.live.log.take_resolutions() {
            if let Some(i) = self.entered.iter().position(|(known, _)| *known == ticket) {
                self.waited = self.waited.max(self.now - self.entered.remove(i).1);
                self.refused += u32::from(is_refusal(&text));
            }
        }
    }

    /// Moves the clock to whichever is next, the end of the writer's call, the time an entry may
    /// wait to, or the next step, and says whether it is a step's time. The loop looks at the
    /// entries at the first two.
    fn advance(&mut self) -> bool {
        self.ends = self
            .held()
            .then(|| self.ends.unwrap_or(self.now + self.call));
        let up = self.entered.iter().map(|(_, at)| at + ENTRY_LIMIT).min();
        let next = [self.ends, up].into_iter().flatten().min();
        let Some(next) = next.filter(|next| *next <= self.next_step) else {
            self.now = self.next_step;
            self.next_step += VIRTUAL_SECOND;
            return true;
        };
        self.now = next;
        if self.ends == Some(next) {
            self.ends = None;
            {
                let (state, changed) = &*self.gate;
                state.lock().unwrap().may += 1;
                changed.notify_all();
            }
            self.held();
            self.look();
        } else {
            let day = Duration::from_secs(24 * 3600);
            self.live.log.session.set_entry_limit(Duration::ZERO);
            self.look();
            self.live.log.session.set_entry_limit(day);
        }
        false
    }

    /// The clock goes on to the next step, which has `rows` refused commands.
    fn step(&mut self, rows: usize) {
        while !self.advance() {}
        self.seconds += 1;
        if rows == 0 {
            self.live.step(SECOND, Vec::new());
        } else {
            self.live.refused_commands(rows);
        }
        self.mark();
    }

    /// Enters a range change behind the last step.
    fn enter(&mut self) {
        let nm = if self.live.range() == 90 { 60 } else { 90 };
        let applied = self.live.view(crate::liveview::ViewRequest::Range { nm });
        if let crate::input_log::Outcome::EntryWaiting(ticket) = applied.outcome {
            self.entered.push((ticket, self.now));
        }
        self.mark();
    }

    /// Lets the disk answer at once from now on, and gives the session back.
    fn healed(self) -> Live {
        let (state, changed) = &*self.gate;
        state.lock().unwrap().may = u64::MAX;
        changed.notify_all();
        self.live
    }

    fn syncs(&self) -> u64 {
        self.gate.0.lock().unwrap().syncs
    }

    fn stopped(&self) -> bool {
        self.live.log.session.stop().is_some()
    }
}

/// Two hundred rows in one step on a disk that takes 0.3 s for every call, and the steps after it.
/// The loop is never held: no step waits for the writer, which is held itself while each is made.
fn a_burst_of_200_rows(name: &str, pacing: crate::durable_sync::Pacing) {
    const ROWS: usize = 200;
    const AFTER: u64 = 40;
    let call = 300_000_000;
    let mut disk = Clocked::start(name, Slow::EveryCall, call, pacing);
    let before = disk.syncs();
    disk.step(ROWS);
    for second in 0..AFTER {
        disk.step(0);
        if second == AFTER / 2 {
            disk.enter();
        }
        disk.live.assert_logging(&format!("second {second}"));
    }
    let syncs = disk.syncs() - before;
    let live = disk.healed();
    // The rows are four batches and as many flushes, a sync each. The range change entered when they
    // are done is a row and a flush of its own. The step of the burst and the forty after it are one
    // each.
    let most = 4 + 1 + 4 + 1 + 1 + AFTER;
    assert!(syncs <= most, "{syncs} syncs, {most} at the most");
    assert!(syncs > AFTER, "the calls were counted: {syncs}");
    assert_eq!(live.rows_waiting(), 0, "every row was flushed");
    live.wait_until_durable();
    assert_eq!(live.chain_texts().len(), ROWS + 1);
    let trail = live.log.session.apply_trail();
    assert_eq!(trail.len(), 1, "the range change took effect");
    for (ticket, durable, flushed) in trail {
        assert!(durable >= flushed, "entry {ticket}: {durable} of {flushed}");
    }
    let chain = bytes_of(&live.dir.join("entry-audit.log"));
    let log = live.dir.join("run.log");
    let (summary, dir) = live.finish();
    assert_eq!(summary.stop, None);
    let behind = summary.durable.expect("a writer ran").behind;
    assert_eq!(behind.full_waits, 0, "no step waited for room");
    assert!(behind.max_lag <= 10, "{behind:?}");
    let replay_dir = scratch("burst-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    replay_log_with(&mut runtime_with(true), &mut side, &bytes_of(&log)).expect("replay");
    assert_eq!(
        chain,
        bytes_of(&replay_dir.join("entry-audit.log")),
        "the chain, byte for byte"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: at a sync a row, two hundred rows and their flushes hold the writer for minutes at 0.3 s
// a call, and the log comes to ten seconds behind. At a sync for each 64 rows they are some
// seconds' work, and the steps, at two calls each, leave the disk two fifths of its time to do it.
// REQ: OA-REG-078, OA-REG-115, OA-REG-116
#[test]
fn a_burst_of_rows_on_a_slow_disk_does_not_stop_the_log() {
    a_burst_of_200_rows("burst", crate::durable_sync::Pacing::Paced);
}

// The same in a run whose hand-over waits for room, with nobody at it: there a log ten seconds
// behind holds the loop.
// REQ: OA-REG-078, OA-REG-115, OA-REG-116
#[test]
fn a_burst_of_rows_on_a_slow_disk_does_not_hold_a_loop_that_waits_for_room() {
    a_burst_of_200_rows("burst-unpaced", crate::durable_sync::Pacing::Unpaced);
}

/// What a disk of one speed comes to over a run of the virtual clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Speed {
    /// The first second the strip said the log was behind, and the second the log stopped in.
    behind_at: Option<u64>,
    stopped_at: Option<u64>,
    /// The longest a command waited, in milliseconds, and the commands refused for it.
    waited_ms: u64,
    refused: u32,
}

/// Steps once a second for `seconds` with a burst of 16 rows and a range change every ten.
fn speed(slow: Slow, call_ms: u64, seconds: u64) -> Speed {
    let name = format!("clocked-{call_ms}");
    let pacing = crate::durable_sync::Pacing::Paced;
    let mut disk = Clocked::start(&name, slow, call_ms * 1_000_000, pacing);
    let mut out = Speed {
        behind_at: None,
        stopped_at: None,
        waited_ms: 0,
        refused: 0,
    };
    for second in 1..=seconds {
        if second % 10 == 1 {
            disk.step(16);
            disk.enter();
        } else {
            disk.step(0);
        }
        if out.behind_at.is_none() && crate::runtime::regional_log_behind(&disk.live.rt).is_some() {
            out.behind_at = Some(second);
        }
        if disk.stopped() {
            out.stopped_at = Some(second);
            break;
        }
    }
    out.waited_ms = disk.waited / 1_000_000;
    out.refused = disk.refused;
    let (_, dir) = disk.healed().finish();
    let _ = std::fs::remove_dir_all(dir);
    out
}

// Derivation: the table `measured_speeds_on_the_clock_of_the_test` makes, at the edges the
// requirement states. A step is two calls, one of them a sync; a burst of 16 rows with a command
// behind it is some ten more, and a second record goes ahead of each step while the log is behind.
// With slow syncs the log keeps up and the command takes effect at 0.62 s; at 0.70 s it still keeps
// up and the command does not reach the disk in its five seconds; at 0.72 s the log reaches ten
// seconds behind. With every call slow the edges are 0.26 s and 0.30 s.
// REQ: OA-REG-115
#[test]
fn the_slowest_disk_the_log_keeps_up_with() {
    let at = |slow, ms| {
        let seen = speed(slow, ms, 600);
        (seen.stopped_at.is_none(), seen.refused == 0)
    };
    assert_eq!(at(Slow::Syncs, 620), (true, true));
    assert_eq!(at(Slow::Syncs, 700), (true, false));
    assert_eq!(at(Slow::Syncs, 720), (false, false));
    assert_eq!(at(Slow::EveryCall, 260), (true, true));
    assert_eq!(at(Slow::EveryCall, 300), (false, false));
}

/// Steps of the clock at `call` with a burst of 16 rows and a range change every ten, until the log
/// stops or `seconds` are over.
fn go_on(disk: &mut Clocked, seconds: u64) {
    for _ in 0..seconds {
        if disk.seconds % 10 == 0 {
            disk.step(16);
            disk.enter();
        } else {
            disk.step(0);
        }
        if disk.stopped() {
            return;
        }
    }
}

/// The text of the strip's line for a stopped log, as the frame last published carries it, with its
/// colour's rule: the kind is one the display draws in the alert colour, and its next step.
fn stopped_line(live: &Live) -> Option<(String, u8)> {
    use oa_display_interface::STATUS_LOG_STOPPED;
    live.rt
        .presentation_frame()
        .expect("a frame was published")
        .statuses
        .iter()
        .find(|status| status.kind == STATUS_LOG_STOPPED)
        .map(|status| (status.text.as_str().to_owned(), status.next_step))
}

/// A time of the session as the strip writes it.
fn clock_text(at_ns: i64) -> String {
    let second = at_ns / SECOND;
    format!(
        "{:02}:{:02}:{:02}",
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

// Derivation: every sync takes a second for thirty seconds, with a burst of 16 rows and a command every
// ten, and then the disk is fast. A step is one sync, so the log falls behind by what the bursts
// and flushes add and stays inside its bound (it would stop at second 33). It catches up: every
// second is on disk, every row is on the chain once, no wait for room was made and nothing
// was stopped; the replay of the log makes the same chain.
// REQ: OA-REG-115
#[test]
fn a_slow_spell_of_thirty_seconds_is_caught_up_with_nothing_lost() {
    let paced = crate::durable_sync::Pacing::Paced;
    let mut disk = Clocked::start("spell", Slow::Syncs, VIRTUAL_SECOND, paced);
    go_on(&mut disk, 30);
    assert!(!disk.stopped(), "the log carries the spell");
    assert!(
        crate::runtime::regional_log_behind(&disk.live.rt).is_some(),
        "and is behind at its end"
    );
    let mut live = disk.healed();
    live.wait_until_durable();
    until_flushed(&mut live);
    live.step(SECOND, Vec::new());
    live.step(SECOND, Vec::new());
    live.wait_until_durable();
    live.assert_logging("after the spell");
    assert_eq!(crate::runtime::regional_log_behind(&live.rt), None);
    // Three bursts of 16 refused commands and three range changes, accepted or refused: a record
    // each at the least.
    assert!(live.chain_texts().len() >= 3 * 16 + 3);
    assert!(live
        .chain_texts()
        .iter()
        .all(|text| !text.contains("CHAIN-GAP")));
    let chain = bytes_of(&live.dir.join("entry-audit.log"));
    let log = live.dir.join("run.log");
    let (summary, dir) = live.finish();
    assert_eq!((summary.stop.as_ref(), summary.unlogged), (None, 0));
    let durable = summary.durable.expect("a writer ran");
    assert_eq!(durable.requested_cutoffs, durable.durable_cutoffs);
    assert_eq!(durable.behind.full_waits, 0, "no step waited for room");
    let replay_dir = scratch("spell-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    replay_log_with(&mut runtime_with(true), &mut side, &bytes_of(&log)).expect("replay");
    assert_eq!(chain, bytes_of(&replay_dir.join("entry-audit.log")));
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: every call takes a second, so a step's two calls (and a second record while the log is
// behind) are more than the second there is: the log comes to its bound, eleven seconds not on disk,
// before the thirty are over, and stops. The frame that follows says so in the line of a
// stopped log, which names the last second that is on disk (the writer's own count) and asks for the
// technician. The picture goes on: the next ten steps each publish a frame at their time, with the
// count of what is not logged going up and the same second named.
// REQ: OA-REG-115
#[test]
fn a_log_past_its_bound_stops_and_the_strip_names_the_last_second_on_disk_and_the_picture_goes_on()
{
    let paced = crate::durable_sync::Pacing::Paced;
    let mut disk = Clocked::start("past-bound", Slow::EveryCall, VIRTUAL_SECOND, paced);
    go_on(&mut disk, 30);
    assert!(disk.stopped(), "two calls a second do not fit");
    assert!((12..=20).contains(&disk.seconds), "{}", disk.seconds);
    let mut live = disk.healed();
    let on_disk = live.log.session.durable_second().expect("some are on disk");
    assert!(on_disk < live.now_ns - 10 * SECOND, "eleven are not");
    let mut before = 0;
    for n in 0..10 {
        let (applied, _) = live.step(SECOND, Vec::new());
        let frame = applied.frame.expect("the picture goes on");
        assert_eq!(
            frame.surveillance.time_ns, live.now_ns,
            "step {n}: the picture is now"
        );
        let (text, next_step) = stopped_line(&live).expect("the strip says the log stopped");
        let rest = text.strip_prefix("INPUT LOG STOPPED ").expect("the line");
        let (count, rest) = rest.split_once(',').expect("the count");
        let count: u64 = count.parse().expect("a count");
        assert!(count > before, "step {n}: {text}");
        before = count;
        assert_eq!(
            rest,
            format!(" ON DISK TO {}; REPORT TO TECHNICIAN", clock_text(on_disk))
        );
        assert_eq!(next_step, oa_display_interface::STEP_REPORT_TO_TECHNICIAN);
    }
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the sync of the log is held for good and the writer behind it with it. A range change
// is entered, and the steps that follow bring the log to its bound: it stops while the change waits
// for its record. The rule is that of any stopped log: the rows go to the thread that writes nothing
// else, the change takes effect once its record is on the chain there, and one entered after the
// stop does too.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn an_entry_that_waits_when_the_log_passes_its_bound_takes_effect_once_its_record_is_on_the_chain()
{
    let mut live = Live::start_alerts("bound-entry", None, None, &[]);
    live.wait_until_idle();
    let held = crate::step_io::arm_held_after(&live.dir, "input-log-sync", 0);
    live.step(SECOND, Vec::new());
    let before = live.range();
    let nm = |range: i64| i32::try_from(range).unwrap();
    let other = if before == 90 { 60 } else { 90 };
    let applied = live.view(crate::liveview::ViewRequest::Range { nm: nm(other) });
    assert!(matches!(
        applied.outcome,
        crate::input_log::Outcome::EntryWaiting(_)
    ));
    for _ in 0..12 {
        live.step(SECOND, Vec::new());
    }
    assert!(held.held());
    let stop = live.log.session.stop().expect("the log stopped");
    assert!(stop.reason.contains("did not answer"), "{}", stop.reason);
    live.settle(Duration::from_secs(5));
    assert_eq!(live.range(), other, "recorded, then applied");
    let applied = live.view(crate::liveview::ViewRequest::Range { nm: nm(before) });
    assert!(matches!(
        applied.outcome,
        crate::input_log::Outcome::EntryWaiting(_)
    ));
    live.settle(Duration::from_secs(5));
    assert_eq!(live.range(), before);
    assert_eq!(live.chain_texts().len(), 2, "{:#?}", live.chain_texts());
    held.release();
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

/// Forty steps as fast as they go on a disk whose every call takes 0.1 s, driven as `pacing` says:
/// the summary, the longest step and how long the steps took.
fn forty_steps(pacing: crate::durable_sync::Pacing) -> (LogSummary, Duration, Duration) {
    let mut live = Live::start("as-fast-as-it-goes", None, None, &[]);
    live.log.set_pacing(pacing);
    live.wait_until_idle();
    slow_down(&live, Slow::EveryCall, Duration::from_millis(100));
    let (began, mut longest) = (Instant::now(), Duration::ZERO);
    for _ in 0..40 {
        longest = longest.max(live.step(SECOND, Vec::new()).1);
    }
    let took = began.elapsed();
    let (summary, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
    (summary, longest, took)
}

// Derivation: forty steps are at the least eighty calls of 0.1 s, eight seconds of the disk's work, and
// are made as fast as the machine goes. With nobody at the run it waits for the disk: all forty are
// in the log and on disk, and the steps took the time of the calls ahead of the last ten (thirty
// steps of two, six seconds). The same steps in a paced run are not held: the log
// stops at its bound, and no step waits longer than its share (ten times it here, for a loaded machine).
// REQ: OA-REG-115
#[test]
fn a_run_with_nobody_at_it_waits_for_the_disk_and_its_log_is_whole() {
    let (summary, _, took) = forty_steps(crate::durable_sync::Pacing::Unpaced);
    assert_eq!((summary.stop.as_ref(), summary.unlogged), (None, 0));
    let durable = summary.durable.expect("a writer ran");
    assert_eq!(durable.requested_cutoffs, durable.durable_cutoffs);
    assert_eq!(durable.durable_records, summary.records);
    assert!(durable.behind.full_waits > 0, "it waited for room");
    assert!(took > Duration::from_secs(5), "{took:?}");
    let (summary, longest, took) = forty_steps(crate::durable_sync::Pacing::Paced);
    let stop = summary.stop.expect("the log stopped at its bound");
    assert!(stop.reason.contains("ten seconds"), "{}", stop.reason);
    assert!(summary.unlogged > 0);
    let share = crate::durable_sync::STEP_WAIT;
    assert!(longest < share * 10, "{longest:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

// Derivation: a restart applies the forty steps of an old log as fast as the machine goes, to a new log
// on a disk that takes 0.1 s a call. The run it makes ready has a person at it, whose log would
// stop at eleven seconds behind; the rebuild has nobody at it and waits: the new log holds every
// record of the old one, all of them are on disk when the rebuild hands the session over, and the run
// goes on with the picture first. The old run was never behind, so its records are the new log's too, with
// none between them that tells of the rebuild's own lag.
// REQ: OA-REG-109, OA-REG-115
#[test]
fn a_session_rebuilt_on_a_slow_disk_has_its_whole_log_on_disk_before_it_goes_on() {
    let mut live = Live::start("rebuild-slow", None, None, &[]);
    for _ in 0..40 {
        live.step(SECOND, Vec::new());
        live.wait_until_durable();
    }
    let old = live.dir.join("run.log");
    let (old_summary, dir) = live.finish();
    let again = scratch("rebuild-slow-again");
    let mut rt = runtime();
    let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
    let mut fresh = FileLog::create(&again.join("new.log"), adaptation).unwrap();
    fresh.side_mut().entry_audit_path = Some(again.join("entry-audit.log"));
    assert_eq!(fresh.pacing(), Some(crate::durable_sync::Pacing::Paced));
    slow_down_in(&again, Slow::EveryCall, Duration::from_millis(100));
    let (log, resumed) = crate::input_log_recover::resume(&old, None, fresh, &mut rt).unwrap();
    assert_eq!(log.session.stop(), None);
    assert_eq!(resumed.records, old_summary.records);
    let records = log.session.log().records();
    assert_eq!(log.session.durable_watermark().unwrap().1, records);
    assert_eq!(log.pacing(), Some(crate::durable_sync::Pacing::Paced));
    assert_eq!(log.finish().stop, None);
    // The rebuild fell seconds behind its disk and says nothing of it: what it writes of the old run
    // is the old log, byte for byte.
    let (was, is) = (bytes_of(&old), bytes_of(&again.join("new.log")));
    let same = was.iter().zip(&is).take_while(|(a, b)| a == b).count();
    assert_eq!(same, was.len(), "the new log begins with the old one");
    for dir in [again, dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Derivation: the new log's disk does not answer in the rebuild. The session is rebuilt all the same,
// and the restart is told that its new log stopped, where and why, and not only at the next input:
// a new log that holds a part of the session would lose the rest at the next restart. The old log
// did not stop and is not said to have.
// REQ: OA-REG-109, OA-REG-115
#[test]
fn a_restart_is_told_that_its_new_log_stopped_in_the_rebuild() {
    let mut live = Live::start("rebuild-stop", None, None, &[]);
    for _ in 0..10 {
        live.step(SECOND, Vec::new());
        live.wait_until_durable();
    }
    let old = live.dir.join("run.log");
    let (old_summary, dir) = live.finish();
    let again = scratch("rebuild-stop-again");
    let mut rt = runtime();
    let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
    let mut fresh = FileLog::create(&again.join("new.log"), adaptation).unwrap();
    fresh.side_mut().entry_audit_path = Some(again.join("entry-audit.log"));
    fresh.set_writer_limit_for_test(Duration::from_millis(300));
    // The sync of the last second: nothing after it in the rebuild would have found the failure.
    let held = crate::step_io::arm_held_after(&again, "input-log-sync", 9);
    let (log, resumed) = crate::input_log_recover::resume(&old, None, fresh, &mut rt).unwrap();
    assert!(held.held());
    assert_eq!(resumed.stopped, None, "the old log is whole");
    assert_eq!(
        resumed.records, old_summary.records,
        "the session is rebuilt"
    );
    let stop = resumed.new_log_stop.expect("the new log stopped");
    assert!(stop.reason.contains("did not answer"), "{}", stop.reason);
    assert_eq!(log.stop(), Some(&stop));
    held.release();
    let _ = log.finish();
    for dir in [again, dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The seconds a spell at one second for every call leaves the log behind with, when it may be
/// `most` seconds behind: `None` when it stops.
fn spell_with(most: u64) -> Option<u64> {
    let paced = crate::durable_sync::Pacing::Paced;
    let name = format!("spell-{most}");
    let mut disk = Clocked::start(&name, Slow::EveryCall, VIRTUAL_SECOND, paced);
    disk.live.log.session.set_most_behind(most);
    go_on(&mut disk, 30);
    let carried = !disk.stopped();
    let (summary, dir) = disk.healed().finish();
    let size = oa_sealed::open_regular(&dir.join("run.log")).unwrap().1;
    say(&format!(
        "a bound of {most} s: carried {carried}, {:?}, {} records of {size} bytes",
        summary.durable.map(|durable| durable.behind),
        summary.records
    ));
    let _ = std::fs::remove_dir_all(dir);
    carried.then_some(most)
}

// What bound carries thirty seconds at a second for every call, for whoever sets it.
#[test]
#[ignore = "a figure for the requirement"]
fn measured_bound_that_carries_a_spell_with_every_call_slow() {
    let carried = (10..=40).step_by(2).find_map(spell_with);
    say(&format!("the first bound that carries it: {carried:?}"));
}

#[test]
#[ignore = "a table for the requirement"]
fn measured_speeds_on_the_clock_of_the_test() {
    let every_call = (100..=420).step_by(20).chain([1_000, 3_000]);
    let syncs = (100..=500).step_by(200);
    let syncs = syncs.chain((540..=880).step_by(20)).chain([1_000, 3_000]);
    for ms in every_call {
        say(&format!(
            "EveryCall {ms} ms: {:?}",
            speed(Slow::EveryCall, ms, 1_800)
        ));
    }
    for ms in syncs {
        say(&format!(
            "Syncs {ms} ms: {:?}",
            speed(Slow::Syncs, ms, 1_800)
        ));
    }
}

// ---- one call is timed, not a job of rows ----

/// The limit on a call in these tests, and the time each call takes: a job of 200 rows makes eight
/// slow calls, so it runs for more than twice the limit and no call for more than a third of it.
const CALL_LIMIT: Duration = Duration::from_millis(1_500);
const CALL: Duration = Duration::from_millis(400);

/// Two hundred rows on a disk that takes [`CALL`] a call, written by the input log's writer or, when
/// `fresh`, by a thread of their own, with [`CALL_LIMIT`] on a call.
fn a_long_job(name: &str, fresh: bool) {
    let mut live = Live::start(name, None, None, &[("audit-sync", Duration::ZERO)]);
    live.wait_until_idle();
    if fresh {
        live.log.session.serve_from_fresh_writer(&mut live.rt);
    }
    live.log.session.set_writer_limit(CALL_LIMIT);
    live.log.session.set_chain_call_limit(CALL_LIMIT);
    let calls = slow_down(&live, Slow::EveryCall, CALL);
    let began = Instant::now();
    live.refused_commands(200);
    until_flushed(&mut live);
    assert!(began.elapsed() > CALL_LIMIT * 2, "the job was a long one");
    live.assert_logging("the job of rows");
    assert_eq!(
        live.log.session.chain_threads_started(),
        usize::from(fresh),
        "no writer was given up"
    );
    assert_eq!(calls.lock().unwrap().get("audit-sync"), Some(&4));
    assert_eq!(live.chain_texts().len(), 200, "no row was lost");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the job of 200 rows runs for 3.2 s, over twice the 1.5 s a call may take, and each of
// its calls for 0.4 s. Timed whole it was taken for a call that hangs and its rows were moved to
// another thread; timed by the call it is left to finish.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn a_long_job_of_rows_on_a_slow_disk_is_not_taken_for_a_call_that_hangs() {
    a_long_job("long-job", false);
}

// The same on the thread that does nothing but write rows, whose limit on a call is the entries'.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn a_long_job_on_the_fresh_writer_is_not_taken_for_a_call_that_hangs() {
    a_long_job("long-job-fresh", true);
}

/// The second batch of a job of rows does not come back: the writer that is on it is given up when
/// that call has run for [`CALL_LIMIT`], as it is for the first call of a job.
fn a_hang_in_the_second_batch(name: &str, fresh: bool) {
    let mut live = Live::start(name, None, None, &[]);
    live.wait_until_idle();
    crate::entry_audit::ungate(&live.dir.join("entry-audit.log"));
    if fresh {
        live.log.session.serve_from_fresh_writer(&mut live.rt);
    }
    live.log.session.set_writer_limit(CALL_LIMIT);
    live.log.session.set_chain_call_limit(CALL_LIMIT);
    let held = crate::step_io::arm_held_after(&live.dir, "audit-write", 1);
    live.refused_commands(100);
    let began = Instant::now();
    while !held.held() {
        assert!(began.elapsed() < GATE_WAIT, "the call was not reached");
        live.log.entries_due(&mut live.rt);
        std::thread::sleep(Duration::from_millis(1));
    }
    let (hung, before) = (Instant::now(), usize::from(fresh));
    // Another thread is started for the rows when the one on the call is given up.
    while live.log.session.chain_threads_started() == before {
        assert!(hung.elapsed() < GATE_WAIT, "the call was not given up");
        live.log.entries_due(&mut live.rt);
        std::thread::sleep(Duration::from_millis(5));
    }
    let took = hung.elapsed();
    assert!(took > CALL_LIMIT - Duration::from_millis(100), "{took:?}");
    assert!(took < CALL_LIMIT + Duration::from_secs(5), "{took:?}");
    held.release();
    until_flushed(&mut live);
    assert_eq!(live.chain_texts().len(), 100, "each row once");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: 100 rows are two batches; the first lands and the call of the second is held. The time
// of a call runs from its own start, so the rows go to another thread one limit after that and not
// at a time that depends on how long the first batch took. When the call returns its rows are on
// the chain once.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn a_call_that_hangs_later_in_a_job_of_rows_is_given_up_at_the_limit_of_a_call() {
    a_hang_in_the_second_batch("hang-second", false);
}

// The same on the thread that does nothing but write rows.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn a_call_that_hangs_later_in_a_job_of_the_fresh_writer_is_given_up_at_the_limit_of_a_call() {
    a_hang_in_the_second_batch("hang-second-fresh", true);
}

// ---- the close ----

// Derivation: ten steps wait, two slow calls each, on a disk that takes 0.4 s a call: eight seconds
// of work for a close that has 1.5 s. No call hangs. The close ends at its time and says so where
// the log is read: the stop line of the evidence gives the records written and says how many are
// known to be on disk and how many seconds are not, the line after it counts the inputs with no
// record, and the summary names the log. What the file holds replays.
// REQ: OA-REG-115
#[test]
fn a_close_that_runs_out_of_time_says_what_is_not_on_disk() {
    let mut live = Live::start("close-slow", None, None, &[]);
    live.wait_until_idle();
    slow_down(&live, Slow::EveryCall, CALL);
    live.log.session.set_writer_limit(CALL_LIMIT);
    for _ in 0..10 {
        live.step(SECOND, Vec::new());
    }
    live.assert_logging("before the close");
    let (handed, began) = (live.log.session.log().records(), Instant::now());
    let (summary, dir) = live.finish();
    assert!(began.elapsed() < CALL_LIMIT * 2 + Duration::from_secs(5));
    let durable = summary.durable.clone().expect("a writer ran");
    assert!(durable.abandoned);
    let stop = summary.stop.clone().expect("the log says it is cut short");
    assert!(
        stop.reason.contains("did not finish within"),
        "{}",
        stop.reason
    );
    let on_disk = durable.durable_records;
    assert!(
        stop.reason.contains(&format!(
            "the records after the first {on_disk} are not known"
        )),
        "{}",
        stop.reason
    );
    let seconds: u64 = stop
        .reason
        .split("the last ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .expect("the seconds");
    assert!((1..=10).contains(&seconds), "{}", stop.reason);
    assert_eq!(seconds, durable.seconds_waiting);
    assert!(seconds <= handed - on_disk, "a second is a record or more");
    assert_eq!(summary.unlogged, handed - stop.records);
    assert!(summary.unlogged > 0);
    assert!(summary.unanswered.contains(&super::super::INPUT_LOG_FILE));
    let evidence = String::from_utf8(bytes_of(&evidence_path(&dir.join("run.log")))).unwrap();
    let end: Vec<&str> = evidence.lines().rev().take(2).collect();
    assert_eq!(end[0], format!("unlogged\t{}", summary.unlogged));
    assert_eq!(
        end[1],
        format!("stopped\t{}\t{}", stop.records, stop.reason)
    );
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the same ten steps at 0.1 s a call are two seconds of work, and the close has the
// engine's own ten: nothing is lost and nothing is said.
// REQ: OA-REG-115
#[test]
fn a_close_behind_a_slow_disk_that_has_time_loses_nothing() {
    let mut live = Live::start("close-slow-enough", None, None, &[]);
    live.wait_until_idle();
    slow_down(&live, Slow::EveryCall, CALL / 4);
    for _ in 0..10 {
        live.step(SECOND, Vec::new());
    }
    let (summary, dir) = live.finish();
    assert_eq!(summary.stop, None);
    assert_eq!(summary.unlogged, 0);
    assert!(summary.unanswered.is_empty(), "{:?}", summary.unanswered);
    let durable = summary.durable.expect("a writer ran");
    assert_eq!(durable.durable_records, summary.records);
    assert!(!durable.abandoned);
    let _ = std::fs::remove_dir_all(dir);
}

#[path = "entry_chain_torn_tests.rs"]
mod torn;

#[path = "standby_entry_tests.rs"]
mod standby;
