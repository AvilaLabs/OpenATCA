#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Two engines with seats and a witness (OA-REG-144), each engine a process, over relays of the test that
//! are cut. Every gap is printed.

mod common;

use common::{now, signal, Engine, SMALL};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// No test waits for a time but where it says so: each waits for what it asks for, this long at most.
const LIMIT: Duration = Duration::from_secs(30);
/// The cutoffs of a feed, more than any test reads.
const LAST: &str = "600";

/// Printed past the capture of the test harness: the gaps are read from the log of the run.
#[allow(clippy::explicit_write)]
fn say(line: String) {
    writeln!(std::io::stderr(), "{line}").unwrap();
}

/// The sessions here are timed, so one runs at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wall_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_millis()).unwrap()
}

fn until(what: &str, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < LIMIT, "not: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A link: what connects through it is carried until the link is cut.
#[derive(Clone, Default)]
struct Link(Arc<AtomicBool>);

impl Link {
    fn cut(&self, cut: bool) {
        self.0.store(cut, Ordering::SeqCst);
    }

    fn relay(&self, from: &Path, to: PathBuf) {
        let listener = UnixListener::bind(from).unwrap();
        let link = self.clone();
        std::thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let cut = link.0.load(Ordering::SeqCst);
                let Some(far) = (!cut).then(|| UnixStream::connect(&to).ok()).flatten() else {
                    continue;
                };
                link.copy(near.try_clone().unwrap(), far.try_clone().unwrap());
                link.copy(far, near);
            }
        });
    }

    fn copy(&self, mut from: UnixStream, mut to: UnixStream) {
        let cut = Arc::clone(&self.0);
        from.set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        std::thread::spawn(move || {
            let mut bytes = [0; 256];
            while !cut.load(Ordering::SeqCst) {
                match from.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(read) if to.write_all(&bytes[..read]).is_ok() => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    _ => break,
                }
            }
            let _ = from.shutdown(Shutdown::Both);
            let _ = to.shutdown(Shutdown::Both);
        });
    }
}

/// The folders, sockets and links of two engines and a witness, which answers on a thread of the test.
struct Site {
    dir: PathBuf,
    from: String,
    /// Between the engines, from engine 1 to the witness, and from engine 2 to it.
    engines: Link,
    one: Link,
    two: Link,
}

impl Site {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-seat-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let site = Self {
            dir,
            from: now(),
            engines: Link::default(),
            one: Link::default(),
            two: Link::default(),
        };
        let held = site.dir.join("w");
        let witness = held.join("witness.sock");
        std::thread::spawn(move || oa_serve_witness::serve::run(&held));
        until("a witness", || UnixStream::connect(&witness).is_ok());
        for (link, socket, to) in [
            (&site.engines, "1-2", site.dir.join("2").join("seat.sock")),
            (&site.engines, "2-1", site.dir.join("1").join("seat.sock")),
            (&site.one, "1-w", witness.clone()),
            (&site.two, "2-w", witness),
        ] {
            link.relay(&site.dir.join(socket), to);
        }
        site
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    fn seat(&self, engine: u8) -> String {
        let folder = self.path(&engine.to_string());
        let other = self.path(&format!("{engine}-{}", 3 - engine));
        let witness = self.path(&format!("{engine}-w"));
        format!("{folder},{engine},{other},{witness}")
    }

    fn start(&self, args: &[&str], engine: u8) -> Engine {
        let seat = self.seat(engine);
        let mut args = args.to_vec();
        args.extend(["--seat", &seat]);
        Engine::start(&args, &SMALL, &self.from, LAST)
    }

    /// Engine 1, serving.
    fn serving(&self) -> Engine {
        let mut one = self.start(&["--serve", &self.path("live.oalog")], 1);
        one.frame(&mut Vec::new()).unwrap();
        one
    }

    /// Engine 1 serving and engine 2 standing by in step, so that neither record says ALONE, and a frame
    /// of engine 1 made since.
    fn pair(&self) -> (Engine, Engine, i64) {
        let mut one = self.serving();
        let args = ["--standby", &self.path("live.oalog"), &self.path("own")];
        let two = self.start(&args, 2);
        self.in_step();
        let last = goes_on_after(&mut one, wall_ms());
        (one, two, last)
    }

    /// Engine 1 started again on the log of the one that is gone, with a log in `folder`.
    fn again(&self, folder: &str) -> Engine {
        std::fs::create_dir(self.dir.join(folder)).unwrap();
        let log = self.path(&format!("{folder}/log.oalog"));
        self.start(&["--serve", &log, "--resume", &self.path("live.oalog")], 1)
    }

    /// The record on the disk of `of` says `line`.
    fn says(&self, of: &str, line: &str) -> bool {
        let text = std::fs::read_to_string(self.dir.join(of).join("record"));
        text.is_ok_and(|text| text.contains(&format!("\n{line}\n")))
    }

    fn in_step(&self) {
        until("neither is ALONE", || {
            self.says("1", "alone 0") && self.says("2", "alone 0")
        });
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn kill(engine: &mut Engine) {
    engine.child.kill().unwrap();
    engine.child.wait().unwrap();
}

/// What an engine says from here to its end.
fn rest(engine: &mut Engine) -> Vec<String> {
    engine.lines.by_ref().map_while(Result::ok).collect()
}

/// The third cell of each line that starts with `word`, as a number.
fn at(lines: &[String], word: &str, cell: usize) -> Vec<i64> {
    let of = lines.iter().filter(|line| line.starts_with(word));
    of.map(|line| line.split('\t').nth(cell).unwrap().parse().unwrap())
        .collect()
}

/// When each frame among `lines` was made.
fn frames(lines: &[String]) -> Vec<i64> {
    at(lines, "frame\t", 3)
}

/// Reads until a frame made after `ms`: the engine goes on.
fn goes_on_after(engine: &mut Engine, ms: i64) -> i64 {
    loop {
        let frame = engine.frame(&mut Vec::new()).expect("it has ended");
        if frame.made_ms > ms {
            return frame.made_ms;
        }
    }
}

// Derivation: with both its links cut the engine that serves has its last yes 1.5 s from the last question
// that was answered, and the witness is bound 1.6 s from it, so it has stopped before the other has a yes.
// Its log is left as that of an engine that is gone.
// REQ: OA-REG-144
#[test]
fn seat_cut_off_the_engine_that_serves_stops_before_the_other_takes_over() {
    let _one_at_a_time = alone();
    let site = Site::new("cut");
    let (mut one, mut two, seen) = site.pair();
    let cut = wall_ms();
    site.engines.cut(true);
    site.one.cut(true);
    let first = rest(&mut one);
    assert_eq!(one.child.wait().unwrap().code(), Some(3), "{first:?}");
    let stopped = at(&first, "stopped\tNO YES\t", 2)[0];
    let taken = two.line("taken").unwrap();
    let taken: i64 = taken.split('\t').nth(1).unwrap().parse().unwrap();
    let next = two.frame(&mut Vec::new()).unwrap();
    let last = frames(&first).last().copied().unwrap_or(seen);
    say(format!(
        "cut off: stopped {} ms, taken {} ms after the cut, gap {} ms",
        stopped - cut,
        taken - cut,
        next.made_ms - last
    ));
    assert!(stopped <= taken, "{stopped} {taken}");
    assert!(last <= stopped && next.made_ms - last < 5_000);
    goes_on_after(&mut two, next.made_ms);
    assert!(!site.dir.join("live.oalog.durable").exists());
}

// Derivation: an engine needs one yes. With one link cut it has it from the other voter.
// REQ: OA-REG-144
#[test]
fn seat_with_any_one_link_cut_the_same_engine_goes_on_serving() {
    let _one_at_a_time = alone();
    let site = Site::new("each");
    let (mut one, mut two, _) = site.pair();
    for (name, link) in [
        ("1-2", &site.engines),
        ("1-w", &site.one),
        ("2-w", &site.two),
    ] {
        link.cut(true);
        std::thread::sleep(Duration::from_secs(20));
        goes_on_after(&mut one, wall_ms());
        assert!(
            site.says("w", "engine 1") && site.says("2", "engine 1"),
            "{name}"
        );
        link.cut(false);
        site.in_step();
    }
    kill(&mut two);
    assert!(rest(&mut two).iter().all(|line| !line.starts_with("taken")));
}

// Derivation: a witness that has not answered for 1 s has the engine ask the other to write ALONE; a
// question goes every 250 ms, so ALONE is written inside 1.5 s of the cut, with the writes. From then
// on the engine needs nobody.
// REQ: OA-REG-144
#[test]
fn seat_with_the_witness_gone_it_is_alone_in_time_and_then_serves_with_nobody() {
    let _one_at_a_time = alone();
    let site = Site::new("alone");
    let (mut one, mut two, _) = site.pair();
    let cut = Instant::now();
    site.one.cut(true);
    site.two.cut(true);
    until("ALONE", || site.says("1", "alone 1"));
    let took = cut.elapsed();
    say(format!(
        "ALONE written {} ms after the witness was gone",
        took.as_millis()
    ));
    assert!(took < Duration::from_millis(1_500), "{took:?}");
    kill(&mut two);
    std::thread::sleep(Duration::from_secs(4));
    goes_on_after(&mut one, wall_ms());
}

// Derivation: the standby's record says that the engine that served does so ALONE, so it asks nobody.
// REQ: OA-REG-144
#[test]
fn seat_an_engine_that_is_alone_and_ends_is_not_taken_over() {
    let _one_at_a_time = alone();
    let site = Site::new("barred");
    let (mut one, mut two, _) = site.pair();
    site.one.cut(true);
    site.two.cut(true);
    until("ALONE", || {
        site.says("1", "alone 1") && site.says("2", "alone 1")
    });
    kill(&mut one);
    std::thread::sleep(Duration::from_secs(8));
    assert!(site.says("2", "engine 1"));
    kill(&mut two);
    assert!(rest(&mut two).iter().all(|line| !line.starts_with("taken")));
}

// Derivation: an engine stopped for 3 s has no yes that is young when it goes on, and looks before the
// frame.
// REQ: OA-REG-144
#[test]
fn seat_an_engine_that_was_stopped_for_3_s_makes_no_frame_after_it_wakes() {
    let _one_at_a_time = alone();
    let site = Site::new("stopped");
    let (mut one, mut two, seen) = site.pair();
    let process = one.child.id().to_string();
    assert!(signal("-STOP", &process));
    std::thread::sleep(Duration::from_secs(3));
    let woke = wall_ms();
    assert!(signal("-CONT", &process));
    let said = rest(&mut one);
    assert_eq!(one.child.wait().unwrap().code(), Some(3), "{said:?}");
    assert_eq!(at(&said, "stopped\tNO YES\t", 2).len(), 1);
    assert!(frames(&said).iter().all(|made| *made < woke), "{said:?}");
    let next = two.frame(&mut Vec::new()).unwrap();
    say(format!(
        "stopped: gap {} ms",
        next.made_ms - frames(&said).last().copied().unwrap_or(seen)
    ));
}

// Derivation: the standby asks for the next term as soon as it is told, and has it the moment the engine
// that serves has stopped and written it: under 2 s with the cutoffs a second apart.
// REQ: OA-REG-144
#[test]
fn seat_an_ordered_switch_gives_the_session_to_the_standby_at_once() {
    let _one_at_a_time = alone();
    let site = Site::new("ordered");
    let (mut one, mut two, seen) = site.pair();
    two.tell("switch");
    one.tell("switch");
    one.tell("close");
    let first = rest(&mut one);
    assert_eq!(one.child.wait().unwrap().code(), Some(0), "{first:?}");
    assert!(first.iter().all(|line| !line.starts_with("taken")));
    two.line("taken").unwrap();
    let next = two.frame(&mut Vec::new()).unwrap();
    let gap = next.made_ms - frames(&first).last().copied().unwrap_or(seen);
    say(format!("ordered switch: gap {gap} ms"));
    assert!(gap < 2_000, "{gap} ms");
    assert!(site.says("2", "engine 2"));
}

// Derivation: the engine that was killed comes back with its record, which still names it, and is told
// that the other serves in a newer term.
// REQ: OA-REG-144
#[test]
fn seat_started_again_after_the_other_took_over_it_says_not_mine_and_shows_nothing() {
    let _one_at_a_time = alone();
    let site = Site::new("not-mine");
    let (mut one, mut two, _) = site.pair();
    kill(&mut one);
    two.line("taken").unwrap();
    let mut again = site.again("again");
    let said = rest(&mut again);
    assert_eq!(again.child.wait().unwrap().code(), Some(3), "{said:?}");
    assert!(said.contains(&"not mine\t2".to_owned()), "{said:?}");
    assert!(frames(&said).is_empty(), "{said:?}");
    goes_on_after(&mut two, wall_ms());
}

// Derivation: the restart is begun from 0 to 2.85 s after the kill, on both sides of the moment the
// standby has its yes. Whichever has it, the other does not serve.
// REQ: OA-REG-144
#[test]
fn seat_started_again_while_the_standby_takes_over_exactly_one_of_the_two_serves() {
    let _one_at_a_time = alone();
    let mut won = [0, 0];
    for run in 0..20 {
        let site = Site::new(&format!("race-{run}"));
        let (mut one, mut two, _) = site.pair();
        kill(&mut one);
        std::thread::sleep(Duration::from_millis(run * 150));
        let mut again = site.again("again");
        std::thread::sleep(Duration::from_secs(8));
        kill(&mut again);
        kill(&mut two);
        let (again, two) = (rest(&mut again), rest(&mut two));
        let restarted = !frames(&again).is_empty();
        let taken = two.iter().any(|line| line.starts_with("taken"));
        say(format!(
            "restart {} ms after the kill: the restarted {restarted}, the standby {taken}",
            run * 150
        ));
        assert!(restarted != taken, "{again:?} {two:?}");
        won[usize::from(taken)] += 1;
    }
    say(format!(
        "the restarted served {} times, the standby {}",
        won[0], won[1]
    ));
}

// Derivation: both engines are gone. The witness says yes to the engine its record names, and a record
// that says ALONE needs no yes.
// REQ: OA-REG-144
#[test]
fn seat_with_both_ended_one_started_again_serves_by_the_witness_or_alone_by_its_record() {
    let _one_at_a_time = alone();
    for by_its_record in [false, true] {
        let site = Site::new(&format!("both-{by_its_record}"));
        let (mut one, mut two, _) = site.pair();
        if by_its_record {
            site.one.cut(true);
            site.two.cut(true);
            until("ALONE", || site.says("1", "alone 1"));
        }
        // The standby first, so that it does not go on.
        kill(&mut two);
        kill(&mut one);
        site.engines.cut(true);
        let started = wall_ms();
        let mut again = site.again("again");
        let first = again.frame(&mut Vec::new()).expect("it does not serve");
        say(format!(
            "both ended, ALONE {by_its_record}: the first frame after {} ms",
            first.made_ms - started
        ));
    }
}

/// The lines of the error stream of a process, as they come.
fn heard(stream: ChildStderr) -> mpsc::Receiver<String> {
    let (said, lines) = mpsc::channel();
    std::thread::spawn(move || {
        let read = BufReader::new(stream).lines().map_while(Result::ok);
        read.map(|line| said.send(line)).all(|sent| sent.is_ok())
    });
    lines
}

// Derivation: an engine that is not ALONE gives itself no right: with nobody to ask it makes no frame and
// says so, and serves once the witness is there.
// REQ: OA-REG-144
#[test]
fn seat_started_again_with_nobody_to_ask_it_waits_and_says_so() {
    let _one_at_a_time = alone();
    let site = Site::new("nobody");
    let (mut one, mut two, _) = site.pair();
    // Both at once, before the one that serves has written ALONE.
    kill(&mut two);
    kill(&mut one);
    assert!(site.says("1", "alone 0"));
    site.engines.cut(true);
    site.one.cut(true);
    std::fs::create_dir(site.dir.join("again")).unwrap();
    let log = site.path("again/log.oalog");
    let seat = site.seat(1);
    let mut again = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(["--serve", &log, "--resume", &site.path("live.oalog")])
        .args([
            "--seat",
            &seat,
            "--feed-from",
            &site.from,
            "--seconds",
            LAST,
        ])
        .args(SMALL)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let errors = heard(again.stderr.take().unwrap());
    let lines = BufReader::new(again.stdout.take().unwrap()).lines();
    let mut again = Engine {
        child: again,
        lines,
    };
    std::thread::sleep(Duration::from_secs(10));
    let waiting = errors
        .try_iter()
        .filter(|l| l.contains("waiting for a yes"));
    assert!(waiting.count() >= 5);
    let restored = wall_ms();
    site.one.cut(false);
    let first = again.frame(&mut Vec::new()).expect("it does not serve");
    say(format!(
        "nobody to ask: the first frame {} ms after the witness was back",
        first.made_ms - restored
    ));
    assert!(first.made_ms >= restored, "a frame before anyone was asked");
}
