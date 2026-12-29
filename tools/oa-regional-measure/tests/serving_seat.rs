#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Two engines with seats and a witness (OA-REG-144), each engine a process, over relays of the test that
//! are cut. Every gap is printed.

mod common;
#[path = "serving_seat/pair.rs"]
mod pair;

use common::switches::{connect, enter, next_frame, send, Picture};
use common::{now, signal, Engine, SMALL};
use oa_display_interface as dif;
use oa_display_stream::Client;
use oa_log_link::names::Name;
use oa_regional_measure::serving::served_runtime;
use oa_regional_session::cli::ModelSource;
use oa_regional_session::input_log::InputSide;
use oa_regional_session::input_log_file::{evidence_path, open_evidence, open_log, replay_check};
use oa_regional_session::operator::served::{Console, FromDisplay};
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::FIXM_OUT_ENV;
use oa_serve_witness::wire::{Answer, Request, ANSWERS, ASKS};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// What was seen to happen and when.
type Seen = Vec<(Instant, String)>;

/// Where it is written down, once someone asks for it.
type Tap = Arc<Mutex<Option<Seen>>>;

fn note(tap: &Tap, what: impl FnOnce() -> String) {
    let mut seen = tap.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(seen) = seen.as_mut() {
        seen.push((Instant::now(), what()));
    }
}

/// A piece on a link in words: a ticket, a question, an answer, or else its length.
fn words(bytes: &[u8]) -> String {
    if let Ok(asks) = <&[u8; ASKS]>::try_from(bytes) {
        return match Request::decode(asks) {
            Some((Request::Question(q), _)) => format!(
                "question {} of engine {}, term {}, alone {}",
                q.number, q.engine, q.term, q.alone
            ),
            _ => "the word that a run has ended".into(),
        };
    }
    let answer = <&[u8; ANSWERS]>::try_from(bytes).ok();
    if let Some(a) = answer.and_then(Answer::decode) {
        return format!("answer {}, no: {:?}", a.number, a.no);
    }
    format!("{} bytes", bytes.len())
}

/// Writes down each change of the record in `folder`, with how long before the change was seen the
/// record was written: what the disk took to hold it.
fn watch_record(tap: Tap, folder: PathBuf) {
    std::thread::spawn(move || {
        let path = folder.join("record");
        let mut held = String::new();
        while folder.exists() {
            let now = std::fs::read_to_string(&path).unwrap_or_default();
            if now != held {
                let written = std::fs::metadata(&path).and_then(|m| m.modified());
                let took = written.ok().and_then(|at| at.elapsed().ok());
                let alone = now.contains("\nalone 1\n");
                note(&tap, || {
                    let name = folder.file_name().unwrap_or_default();
                    format!("record of {name:?}: alone {alone}, written {took:?} before")
                });
                held = now;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
}

/// A link: what connects through it is carried, each piece after the delay, until the link is cut. With a
/// rate in the third place, in bytes a second, it takes no more than that from each side. With the fourth set
/// it drops the word that a run has ended.
#[derive(Clone, Default)]
struct Link(
    Arc<AtomicBool>,
    Arc<AtomicU64>,
    Arc<AtomicU64>,
    Arc<AtomicBool>,
    Tap,
);

impl Link {
    fn cut(&self, cut: bool) {
        self.0.store(cut, Ordering::SeqCst);
    }

    fn relay(&self, from: &Path, to: PathBuf) {
        let listener = UnixListener::bind(from).unwrap();
        let link = self.clone();
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = name.unwrap_or_default();
        std::thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let cut = link.0.load(Ordering::SeqCst);
                let Some(far) = (!cut).then(|| UnixStream::connect(&to).ok()).flatten() else {
                    continue;
                };
                note(&link.4, || format!("{name}: connected"));
                let asks = near.try_clone().unwrap();
                link.copy(asks, far.try_clone().unwrap(), format!("{name} out"));
                link.copy(far, near, format!("{name} back"));
            }
        });
    }

    fn copy(&self, mut from: UnixStream, mut to: UnixStream, way: String) {
        let tap = Arc::clone(&self.4);
        let (cut, late, rate) = (
            Arc::clone(&self.0),
            Arc::clone(&self.1),
            Arc::clone(&self.2),
        );
        let dropped = Arc::clone(&self.3);
        from.set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        // What is read waits its time on a thread of its own, so that no piece waits for the one before.
        let (on_the_way, arrivals) = mpsc::channel::<(Instant, Vec<u8>)>();
        let lost = Arc::clone(&cut);
        std::thread::spawn(move || {
            for (due, bytes) in arrivals {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                // What was on the link when it was cut does not arrive.
                if lost.load(Ordering::SeqCst) || to.write_all(&bytes).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(Shutdown::Both);
        });
        std::thread::spawn(move || {
            let mut bytes = vec![0; 1 << 16];
            while !cut.load(Ordering::SeqCst) {
                // A slow link takes little at a time, and the rest waits in the sender's buffers.
                let rate = rate.load(Ordering::SeqCst);
                let most = if rate == 0 { bytes.len() } else { 1 << 12 };
                match from.read(&mut bytes[..most]) {
                    Ok(0) => break,
                    // A word is written in one piece.
                    Ok(_) if dropped.load(Ordering::SeqCst) && bytes.starts_with(b"OAWE") => {}
                    Ok(read) => {
                        note(&tap, || format!("{way}: {}", words(&bytes[..read])));
                        let due =
                            Instant::now() + Duration::from_millis(late.load(Ordering::SeqCst));
                        if on_the_way.send((due, bytes[..read].to_vec())).is_err() {
                            break;
                        }
                        if rate > 0 {
                            let read = u64::try_from(read).unwrap_or(u64::MAX);
                            std::thread::sleep(Duration::from_micros(read * 1_000_000 / rate));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    _ => break,
                }
            }
            note(&tap, || format!("{way}: closed"));
            let _ = from.shutdown(Shutdown::Both);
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
    /// The link of the logs, both ways, when each engine has its own folder.
    log: Option<Link>,
    /// No engine is told of the other copy (`--other-copy`): the control of the loss test.
    untold: bool,
    /// The load of each engine, and what each is given beside it.
    load: Vec<&'static str>,
    more: Vec<String>,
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
            log: None,
            untold: false,
            load: SMALL.to_vec(),
            more: Vec::new(),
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

    /// A site where each engine has its own folder: the sender of each log carries it over the link of the
    /// logs to a keeper on the other machine, and the standby follows the copy.
    fn two_folders(name: &str) -> Self {
        let mut site = Self::new(name);
        let log = Link::default();
        std::fs::create_dir(site.dir.join("m1")).unwrap();
        for (keeper, folder, copy, sends) in [
            ("k2.sock", "m1", "copy2", "to-k2"),
            ("k1.sock", "own", "copy1", "to-k1"),
        ] {
            let (keeper, copy) = (site.dir.join(keeper), site.dir.join(copy));
            let socket = site.dir.join(sends);
            log.relay(&socket, keeper.clone());
            std::thread::spawn(move || oa_log_link::keep::keep(&copy, &keeper));
            let folder = site.dir.join(folder);
            std::thread::spawn(move || {
                // The standby makes its folder when it first has something for it.
                while !folder.exists() && socket.parent().is_some_and(Path::exists) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let going = AtomicBool::new(false);
                oa_log_link::send::send(&folder, &socket, Default::default(), &going)
            });
        }
        site.log = Some(log);
        site
    }

    /// The log engine 1 writes, and the one the standby follows.
    fn live(&self) -> String {
        match self.log {
            Some(_) => self.path("m1/live.oalog"),
            None => self.path("live.oalog"),
        }
    }

    fn followed(&self) -> String {
        match self.log {
            Some(_) => self.path("copy2/live.oalog"),
            None => self.path("live.oalog"),
        }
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
        self.start_until(args, engine, LAST)
    }

    /// As [`Site::start`], with a feed that ends after cutoff `last`.
    fn start_until(&self, args: &[&str], engine: u8, last: &str) -> Engine {
        let seat = self.seat(engine);
        let displays = self.path(&format!("{engine}.sock"));
        let copy = self.path(&format!("to-k{}.answers", 3 - engine));
        let mut args = args.to_vec();
        args.extend(["--seat", &seat]);
        if self.log.is_some() && !self.untold {
            args.extend(["--other-copy", &copy]);
        }
        if !self.more.is_empty() {
            args.extend(["--displays", &displays]);
            args.extend(self.more.iter().map(String::as_str));
        }
        Engine::start(&args, &self.load, &self.from, last)
    }

    /// Engine 1, serving.
    fn serving(&self) -> Engine {
        let mut one = self.start(&["--serve", &self.live()], 1);
        one.frame(&mut Vec::new()).unwrap();
        one
    }

    /// Engine 1 serving and engine 2 standing by in step, so that neither record says ALONE, and a frame
    /// of engine 1 made since.
    fn pair(&self) -> (Engine, Engine, i64) {
        let mut one = self.serving();
        until("a log to follow", || Path::new(&self.followed()).exists());
        let args = ["--standby", &self.followed(), &self.path("own")];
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

    /// From here on what the link to the witness, the link of the logs and the two records do is
    /// written down.
    fn write_down(&self) {
        for link in [&self.one].into_iter().chain(self.log.as_ref()) {
            *link.4.lock().unwrap() = Some(Vec::new());
        }
        for folder in ["1", "w"] {
            watch_record(Arc::clone(&self.one.4), self.dir.join(folder));
        }
    }

    /// Says what was written down, in order, in milliseconds after `from`.
    fn tell(&self, from: Instant) {
        let links = [&self.one].into_iter().chain(self.log.as_ref());
        let mut seen: Seen = links
            .flat_map(|link| link.4.lock().unwrap().take().unwrap_or_default())
            .collect();
        seen.sort_by_key(|(at, _)| *at);
        for (at, what) in seen {
            let after = i128::try_from(at.saturating_duration_since(from).as_millis()).unwrap();
            let before = i128::try_from(from.saturating_duration_since(at).as_millis()).unwrap();
            say(format!("late\t{} ms\t{what}", after - before));
        }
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

// Derivation: the order is given to the engine that serves and to nobody else, so the standby has it only
// from the mark beside the log: without the mark it takes the closed log for the end of the session and
// ends. A standby that is given the order says that it does not serve.
// REQ: OA-REG-144
#[test]
fn seat_the_order_given_to_the_engine_that_serves_alone_switches() {
    let _one_at_a_time = alone();
    let site = Site::new("hand-over");
    let (mut one, mut two, seen) = site.pair();
    two.tell("hand over");
    let refused = two.line("SWITCH REFUSED").unwrap();
    assert!(refused.ends_with("this engine does not serve"), "{refused}");
    one.tell("hand over");
    let first = rest(&mut one);
    assert_eq!(one.child.wait().unwrap().code(), Some(0), "{first:?}");
    two.line("taken").unwrap();
    let next = two.frame(&mut Vec::new()).unwrap();
    let gap = next.made_ms - frames(&first).last().copied().unwrap_or(seen);
    say(format!("hand over: gap {gap} ms"));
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

/// What `SIGNIN` entries the display of `client` saw accepted, each with a name of its own, until the engine
/// is gone: every third entry signs the last one out again. Each sign-in is sent `late` after a frame.
fn entries(client: &mut Client, accepted: &Mutex<Vec<String>>, late: Duration) {
    let mut seq = 0;
    let mut answered = |client: &mut Client, line: &str, claim| {
        seq += 1;
        send(client, seq, line, claim);
        loop {
            let frame = dif::decode(&next_frame(client)?).unwrap().0;
            let waits = [dif::ENTRY_RECORDING, dif::ENTRY_RECORDING_LATE];
            let of = |it: &&dif::EntryResult| it.entry_seq == seq && !waits.contains(&it.state);
            if let Some(result) = frame.entries.iter().find(of) {
                return Some(result.state == dif::ENTRY_ACCEPTED);
            }
        }
    };
    // The frame a display is given when it connects may be old: the one after it is new.
    if !late.is_zero() && (next_frame(client).is_none() || next_frame(client).is_none()) {
        return;
    }
    for n in 0.. {
        std::thread::sleep(late);
        let name = format!("C{n:03}");
        let nobody = (0, [0; 8]);
        let Some(taken) = answered(client, &format!("SIGNIN 1 {name}"), nobody) else {
            return;
        };
        if taken {
            accepted.lock().unwrap().push(name.clone());
        } else {
            say(format!("{name} was not accepted"));
        }
        let mut claimed = [0; 8];
        claimed[..name.len()].copy_from_slice(name.as_bytes());
        for line in ["ACTOR 1", "SIGNOUT 1"] {
            if answered(client, line, (1, claimed)).is_none() {
                return;
            }
        }
    }
}

/// Gives the engines of `site` displays, with the controllers the entries sign in.
fn with_displays(site: &mut Site) {
    let names: String = (0..200).map(|n| format!("controller C{n:03}\n")).collect();
    std::fs::write(site.dir.join("controllers"), names).unwrap();
    site.more = vec!["--controllers".into(), site.path("controllers")];
}

// Derivation: a stopped engine writes nothing, so the count of its documents is settled once it is
// stopped, and it must not grow after it wakes without the seat. The standby is given a path of its own, with
// a socket file that nothing listens on, as an engine that is gone leaves one.
// REQ: OA-FIXM-029
#[test]
fn seat_only_the_engine_that_serves_publishes_fixm_and_the_next_begins_with_every_flight() {
    let _one_at_a_time = alone();
    let mut site = Site::new("fixm");
    with_displays(&mut site);
    let (own, other) = (site.dir.join("fixm-1.sock"), site.dir.join("fixm-2.sock"));
    drop(UnixListener::bind(&other).unwrap());
    std::env::set_var(FIXM_OUT_ENV, &own);
    let mut one = site.serving();
    until("a log to follow", || Path::new(&site.followed()).exists());
    std::env::set_var(FIXM_OUT_ENV, &other);
    let args = ["--standby", &site.followed(), &site.path("own")];
    let mut two = site.start(&args, 2);
    std::env::remove_var(FIXM_OUT_ENV);
    site.in_step();
    let mut subscriber = connect(&own);
    let documents = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&documents);
    let reads = std::thread::spawn(move || {
        while next_frame(&mut subscriber).is_some() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    until("documents", || documents.load(Ordering::SeqCst) > 2);
    assert!(
        UnixStream::connect(&other).is_err(),
        "the standby opened it"
    );
    // It waits at the path before there is anything to take over, to be given the first document.
    let next = std::thread::spawn(move || next_frame(&mut connect(&other)).unwrap());
    let process = one.child.id().to_string();
    assert!(signal("-STOP", &process));
    std::thread::sleep(Duration::from_secs(3));
    let settled = documents.load(Ordering::SeqCst);
    assert!(signal("-CONT", &process));
    rest(&mut one);
    reads.join().unwrap();
    assert_eq!(documents.load(Ordering::SeqCst), settled);
    two.line("taken").unwrap();
    let first = String::from_utf8(next.join().unwrap()).unwrap();
    assert!(first.contains("\nfull-state: true\n"), "{first}");
}

/// The details of every record of the entry chain in `folder`.
fn chain_details(folder: &Path) -> Vec<String> {
    let chain = folder.join("entry-audit.log");
    let mut records = Vec::new();
    if chain.exists() {
        let end = oa_audit_log::shell::chain_end(&chain).unwrap();
        oa_audit_log::shell::read_records(&chain, end.verified.checkpoint, &mut |record| {
            let details = &record.event.details[..usize::from(record.event.details_len)];
            records.push(String::from_utf8_lossy(details).into_owned());
        })
        .unwrap();
    }
    records
}

/// How many records of that chain say that the session was taken past engine `past`.
fn ordered_past(folder: &Path, past: u8) -> usize {
    let said = format!("past_engine\t{past}\nordered_unix_s\t");
    let records = chain_details(folder).into_iter();
    records
        .filter(|record| record.contains(&said) && record.contains("\nlog_to_wall_ms\t"))
        .count()
}

/// Which of `names` the entry chain of the engine that stood by, in `folder`, does not have as signed in. Its
/// log is no proof: it has the request before the entry is accepted.
fn lacks(folder: &Path, names: &[String]) -> Vec<String> {
    let records = chain_details(folder);
    let has = |name: &String| {
        let signed_in = format!("\nincoming\t{name}\n");
        records.iter().any(|record| {
            record.contains("\nevent\tsign-in\nresult\taccepted\n") && record.contains(&signed_in)
        })
    };
    names.iter().filter(|name| !has(name)).cloned().collect()
}

/// One loss of the machine of the engine that serves, at once when its display has seen 1, 2 or 3 sign-ins
/// accepted, by `run`: the link of the logs, which takes 200 ms, is cut and the engine killed. A sign-in is
/// sent 120 ms before a cutoff, so that it is written less than the link's time before it is shown. Over
/// a link so slow that the next frame is made before the other has what this one shows, this one is not sent
/// and its answer is never seen. Gives the sign-ins seen accepted and those of them the one that took over
/// lacks.
fn loss(run: usize, untold: bool) -> (Vec<String>, Vec<String>) {
    let mut site = Site::two_folders(&format!("lost-{untold}-{run}"));
    site.untold = untold;
    with_displays(&mut site);
    site.log.as_ref().unwrap().1.store(200, Ordering::SeqCst);
    let (mut one, mut two, _) = site.pair();
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&accepted);
    let socket = site.dir.join("1.sock");
    let late = Duration::from_millis(880);
    let entering = std::thread::spawn(move || entries(&mut connect(&socket), &theirs, late));
    let seen = 1 + run % 3;
    until("the entries", || accepted.lock().unwrap().len() >= seen);
    site.log.as_ref().unwrap().cut(true);
    kill(&mut one);
    entering.join().unwrap();
    two.line("taken").unwrap();
    let first = two.frame(&mut Vec::new()).unwrap();
    goes_on_after(&mut two, first.made_ms);
    kill(&mut two);
    let accepted = accepted.lock().unwrap().clone();
    let lacking = lacks(&site.dir.join("own"), &accepted);
    (accepted, lacking)
}

// Derivation: the machine of the engine that serves is lost: the link of the logs goes and the engine with it,
// just after a sign-in is seen accepted, 20 times. A sign-in shown before the other machine had it would be
// lacking there: the control below, with the same settings, loses such. The log that the other goes on from is
// a prefix of the live one.
// REQ: OA-REG-157, OA-REG-144
#[test]
fn seat_two_folders_no_entry_seen_accepted_is_lost_with_the_machine() {
    let _one_at_a_time = alone();
    for run in 0..20 {
        let (accepted, lacking) = loss(run, false);
        say(format!(
            "loss run {run}: {} accepted, lacking {lacking:?}",
            accepted.len()
        ));
        assert!(lacking.is_empty(), "run {run}: {lacking:?} of {accepted:?}");
    }
}

// Derivation: the control of the test above, with the same kills over the same link and no engine told of the
// other copy, so that an entry is shown whether the other machine has it or not. It loses entries, which
// says that the test above sees a loss.
#[test]
#[ignore = "the control of the loss test: it loses entries"]
fn seat_two_folders_control_without_the_other_copy_entries_seen_accepted_are_lost() {
    let _one_at_a_time = alone();
    let (mut runs, mut lost, mut seen) = (0, 0, 0);
    for run in 0..20 {
        let (accepted, lacking) = loss(run, true);
        say(format!(
            "control run {run}: {} accepted, lacking {lacking:?}",
            accepted.len()
        ));
        runs += usize::from(!lacking.is_empty());
        lost += lacking.len();
        seen += accepted.len();
    }
    say(format!(
        "control: {runs} of 20 runs lost an entry seen accepted, {lost} of {seen} entries"
    ));
    assert!(runs > 0, "the loss test cannot see a loss");
}

// Derivation: both seats answer, so nothing but the silence of the copy says ALONE: after 1 s of it and at
// the next question. ALONE ends only once the other machine's copy has what was written before.
// REQ: OA-REG-157, OA-REG-144
#[test]
fn seat_two_folders_with_the_link_of_the_logs_cut_the_same_engine_goes_on_alone() {
    let _one_at_a_time = alone();
    let mut site = Site::two_folders("link");
    with_displays(&mut site);
    let (mut one, mut two, _) = site.pair();
    let log = site.log.clone().unwrap();
    site.write_down();
    std::thread::sleep(Duration::from_millis(1_500));
    let cut = Instant::now();
    log.cut(true);
    until("ALONE", || site.says("1", "alone 1"));
    let took = cut.elapsed();
    say(format!(
        "two folders: ALONE {} ms after the link was cut",
        took.as_millis()
    ));
    if took >= Duration::from_millis(1_500) {
        site.tell(cut);
    }
    assert!(took < Duration::from_millis(1_500), "{took:?}");
    let mut display = connect(&site.dir.join("1.sock"));
    let taken = enter(&mut display, 1, "SIGNIN 1 C000", (0, [0; 8]));
    assert_eq!(taken.0, dif::ENTRY_ACCEPTED, "{taken:?}");
    goes_on_after(&mut one, wall_ms());
    assert!(site.says("2", "engine 1") && site.says("w", "engine 1"));
    let length = |path: &str| std::fs::metadata(path).map_or(0, |found| found.len());
    let written = length(&site.live());
    assert!(length(&site.followed()) < written);
    log.cut(false);
    until("ALONE is over", || site.says("1", "alone 0"));
    assert!(length(&site.followed()) >= written);
    goes_on_after(&mut one, wall_ms());
    kill(&mut two);
    assert!(rest(&mut two).iter().all(|line| !line.starts_with("taken")));
}

// Derivation: entries are accepted while ALONE, the link comes back and the engine is lost at once, from 0 to
// 1.9 s after. While ALONE is in the record the standby does not take over, and ALONE ends only when its
// machine has them.
// REQ: OA-REG-157, OA-REG-144
#[test]
fn seat_two_folders_after_alone_the_standby_has_every_entry_or_does_not_take_over() {
    let _one_at_a_time = alone();
    let mut won = 0;
    for run in 0..20 {
        let mut site = Site::two_folders(&format!("after-{run}"));
        with_displays(&mut site);
        let (mut one, mut two, _) = site.pair();
        let log = site.log.clone().unwrap();
        log.cut(true);
        until("ALONE", || site.says("1", "alone 1"));
        let mut display = connect(&site.dir.join("1.sock"));
        let taken = enter(&mut display, 1, "SIGNIN 1 C042", (0, [0; 8]));
        assert_eq!(taken.0, dif::ENTRY_ACCEPTED, "{taken:?}");
        log.cut(false);
        std::thread::sleep(Duration::from_millis(run * 100));
        log.cut(true);
        kill(&mut one);
        std::thread::sleep(Duration::from_secs(6));
        kill(&mut two);
        if rest(&mut two).iter().any(|line| line.starts_with("taken")) {
            won += 1;
            let lacking = lacks(&site.dir.join("own"), &["C042".into()]);
            assert!(lacking.is_empty(), "run {run}: {lacking:?}");
        }
    }
    say(format!(
        "two folders: after ALONE the standby took over {won} times of 20, each with the entry"
    ));
}

// Derivation: the standby's feed ends a few cutoffs in. The log goes on, so it is more than 2 cutoffs past the
// feed: the standby is not ready and asks nobody, an order or not.
// REQ: OA-REG-144
#[test]
fn seat_two_folders_a_standby_with_a_dead_feed_does_not_take_an_ordered_switch() {
    let _one_at_a_time = alone();
    let site = Site::two_folders("feed");
    let mut one = site.serving();
    until("a log to follow", || Path::new(&site.followed()).exists());
    let began: i64 = site.from.parse().unwrap();
    let last = wall_ms() / 1_000 - began + 8;
    let args = ["--standby", &site.followed(), &site.path("own")];
    let mut two = site.start_until(&args, 2, &last.to_string());
    site.in_step();
    until("the feed is over", || wall_ms() / 1_000 > began + last + 5);
    two.tell("switch");
    std::thread::sleep(Duration::from_secs(4));
    goes_on_after(&mut one, wall_ms());
    assert!(site.says("1", "engine 1") && site.says("w", "engine 1"));
    assert!(two.child.try_wait().unwrap().is_none());
    kill(&mut two);
    assert!(rest(&mut two).iter().all(|line| !line.starts_with("taken")));
}

// Derivation: the losses of the tests above on one disk, with the standby following a copy: each gap is from
// the last frame of the engine that served to the first of the other.
// REQ: OA-REG-144
#[test]
fn seat_two_folders_the_gaps_of_a_kill_a_cut_a_stop_and_an_ordered_switch() {
    let _one_at_a_time = alone();
    for how in ["killed", "cut off", "stopped 3 s", "ordered"] {
        let site = Site::two_folders(&how.replace(' ', "-"));
        let (mut one, mut two, seen) = site.pair();
        let process = one.child.id().to_string();
        match how {
            "killed" => kill(&mut one),
            "cut off" => {
                site.engines.cut(true);
                site.one.cut(true);
                site.log.as_ref().unwrap().cut(true);
            }
            "stopped 3 s" => {
                assert!(signal("-STOP", &process));
                std::thread::sleep(Duration::from_secs(3));
                assert!(signal("-CONT", &process));
            }
            // The link carries the mark that tells the standby of the order.
            _ => one.tell("hand over"),
        }
        let said = rest(&mut one);
        two.line("taken").unwrap();
        let next = two.frame(&mut Vec::new()).unwrap();
        let gap = next.made_ms - frames(&said).last().copied().unwrap_or(seen);
        say(format!("two folders, {how}: gap {gap} ms"));
        assert!(gap < 5_000, "{how}: {gap} ms");
        goes_on_after(&mut two, next.made_ms);
    }
}

// The wait of a frame with an accepted entry for the other machine's copy, at 10,000 aircraft, over a minute of
// entries. No bound: a measurement.
#[test]
#[ignore = "a measurement; run in release"]
fn seat_two_folders_how_long_a_frame_waits_at_ten_thousand_aircraft() {
    let _one_at_a_time = alone();
    let mut site = Site::two_folders("held");
    with_displays(&mut site);
    site.load = vec!["--aircraft", "10000", "--variant", "conus", "--render"];
    let (mut one, mut two, _) = site.pair();
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&accepted);
    let socket = site.dir.join("1.sock");
    let entering =
        std::thread::spawn(move || entries(&mut connect(&socket), &theirs, Duration::ZERO));
    std::thread::sleep(Duration::from_secs(60));
    one.tell("close");
    let said = rest(&mut one);
    entering.join().unwrap();
    let held = said.iter().find(|line| line.starts_with("held")).unwrap();
    say(format!(
        "10,000 aircraft, {} entries accepted: {held}",
        accepted.lock().unwrap().len()
    ));
    kill(&mut two);
}

/// The numbers of the files of the log `name` in `folder`, of its states with `states`, in order.
fn numbers(folder: &Path, name: &str, states: bool) -> Vec<u32> {
    let Ok(found) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let found = found.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let numbers = found.filter_map(|file| match Name::of(name, &file)? {
        Name::Log(number) if !states => Some(number),
        Name::State(number) if states => Some(number),
        _ => None,
    });
    let mut numbers: Vec<u32> = numbers.collect();
    numbers.sort_unstable();
    numbers
}

/// Each life of an engine of a session has a folder of its own for its log (OA-REG-151): life 1 serves from the
/// first record, each later one begins empty as the standby of the one that serves, and follows the copy that
/// the log link keeps of that one's log.
struct Machines {
    site: Site,
    /// The link from the log of each life, from life 1.
    links: Vec<Link>,
    /// Stops the sender of each life's log.
    stops: Vec<Arc<AtomicBool>>,
    /// The lives whose log has a copy.
    copied: BTreeSet<usize>,
    /// The last cutoff of each life's feed.
    last: &'static str,
    /// The rate, in bytes a second, the link from life 1 has from the start of the next standby; 0 for none.
    slow: u64,
}

impl Machines {
    fn new(name: &str, every: &str) -> Self {
        let mut site = Site::new(name);
        with_displays(&mut site);
        site.more.extend(["--files-every".into(), every.into()]);
        Self {
            site,
            links: Vec::new(),
            stops: Vec::new(),
            copied: BTreeSet::new(),
            last: LAST,
            slow: 0,
        }
    }

    fn folder(&self, life: usize) -> PathBuf {
        self.site.dir.join(format!("f{life}"))
    }

    fn copy(&self, life: usize) -> PathBuf {
        self.site.dir.join(format!("c{life}"))
    }

    /// The name of the log of `life`.
    fn name(life: usize) -> &'static str {
        match life {
            1 => "live.oalog",
            _ => "session.oalog",
        }
    }

    fn display(&self, life: usize) -> Client {
        connect(&self.site.dir.join(format!("d{life}.sock")))
    }

    /// The next life, of `engine`, with the sender of its log and `args`.
    fn life(&mut self, engine: u8, args: &[&str]) -> (usize, Engine) {
        let life = self.links.len() + 1;
        let (link, stop) = (Link::default(), Arc::new(AtomicBool::new(false)));
        let socket = self.site.dir.join(format!("to{life}"));
        link.relay(&socket, self.site.dir.join(format!("k{life}")));
        let (folder, theirs, going) = (self.folder(life), socket.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !folder.exists() && !going.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            oa_log_link::send::send(&folder, &theirs, Default::default(), &going)
        });
        self.links.push(link);
        self.stops.push(stop);
        let seat = self.site.seat(engine);
        let answers = self.site.path(&format!("to{life}.answers"));
        let displays = self.site.path(&format!("d{life}.sock"));
        let mut args = args.to_vec();
        args.extend(["--seat", &seat, "--other-copy", &answers]);
        args.extend(["--displays", &displays]);
        args.extend(self.site.more.iter().map(String::as_str));
        let engine = Engine::start(&args, &self.site.load, &self.site.from, self.last);
        (life, engine)
    }

    /// Life 1: engine 1 serving, ALONE with no other engine there.
    fn first(&mut self) -> Engine {
        std::fs::create_dir(self.folder(1)).unwrap();
        let log = self.folder(1).join(Self::name(1));
        let (_, mut one) = self.life(1, &["--serve", log.to_str().unwrap()]);
        one.frame(&mut Vec::new()).unwrap();
        one
    }

    /// Starts `engine` with nothing, as a machine that has no record of the session, to stand by the life
    /// `serving`: gives it in step, and ALONE is over.
    fn follow(&mut self, engine: u8, serving: usize) -> (usize, Engine) {
        let (life, two) = self.stand_by(engine, serving);
        self.site.in_step();
        (life, two)
    }

    /// Starts `engine` with nothing to stand by the life `serving`, once the copy it follows has begun.
    fn stand_by(&mut self, engine: u8, serving: usize) -> (usize, Engine) {
        let other = self.site.dir.join((3 - engine).to_string());
        until("ALONE", || {
            self.site.says(other.to_str().unwrap(), "alone 1")
        });
        let _ = std::fs::remove_dir_all(self.site.dir.join(engine.to_string()));
        let (copy, name) = (self.copy(serving), Self::name(serving));
        self.links[0].2.store(self.slow, Ordering::SeqCst);
        if self.copied.insert(serving) {
            let (dir, keeper) = (copy.clone(), self.site.dir.join(format!("k{serving}")));
            std::thread::spawn(move || oa_log_link::keep::keep(&dir, &keeper));
        }
        timed("a copy begun", || !numbers(&copy, name, false).is_empty());
        let followed = copy.join(name);
        let own = self.folder(self.links.len() + 1);
        let args = [
            "--standby",
            followed.to_str().unwrap(),
            own.to_str().unwrap(),
        ];
        self.life(engine, &args)
    }

    /// The machine of `life` is lost: its link and its engine. The standby `two`, of `second`, takes over,
    /// and the gap is printed.
    fn lose(&self, life: usize, engine: &mut Engine, two: &mut Engine) {
        self.links[life - 1].cut(true);
        self.stops[life - 1].store(true, Ordering::SeqCst);
        kill(engine);
        let said = rest(engine);
        two.line("taken").unwrap();
        let next = two.frame(&mut Vec::new()).unwrap();
        if let Some(last) = frames(&said).last() {
            say(format!(
                "two machines: engine of life {life} lost, gap {} ms",
                next.made_ms - last
            ));
        }
    }
}

/// Signs `name` in at position 1 and out again, each entry accepted.
fn signs(display: &mut Client, seq: &mut u64, name: &str) {
    let mut claimed = [0; 8];
    claimed[..name.len()].copy_from_slice(name.as_bytes());
    let lines = [
        (format!("SIGNIN 1 {name}"), (0, [0; 8])),
        ("ACTOR 1".into(), (1, claimed)),
        ("SIGNOUT 1".into(), (1, claimed)),
    ];
    for (line, claim) in lines {
        *seq += 1;
        let (state, words) = enter(display, *seq, &line, claim);
        assert_eq!(state, dif::ENTRY_ACCEPTED, "{line}: {words}");
    }
}

/// The next sign-in of a session, at the engine of `life`: its name is kept in `signed`.
fn next_sign_in(machines: &Machines, life: usize, signed: &mut Vec<String>, seq: &mut u64) {
    let name = format!("C{:03}", signed.len());
    signs(&mut machines.display(life), seq, &name);
    signed.push(name);
}

// Derivation: engine 1 serves ALONE past two states with a sign-in before them and one after. A machine with
// nothing has its copy begin at a state, which is not the first file (a copy of all of the log would have it),
// comes in step and is then the engine that serves, with each sign-in in its chain, those before the state
// too. Its standby is started again, with a new folder for its log: it begins at the newest state that the copy
// has by then, not at the one the copy began at.
// REQ: OA-REG-151, OA-REG-156
#[test]
fn seat_two_machines_one_with_nothing_begins_at_a_state_and_takes_over() {
    let _one_at_a_time = alone();
    let mut machines = Machines::new("late", "4");
    let (mut signed, mut seq) = (Vec::new(), 0);
    let mut one = machines.first();
    let states = |machines: &Machines| numbers(&machines.folder(1), "live.oalog", true);
    next_sign_in(&machines, 1, &mut signed, &mut seq);
    until("two states", || states(&machines).len() >= 2);
    next_sign_in(&machines, 1, &mut signed, &mut seq);
    let (life, mut two) = machines.follow(2, 1);
    let copy = machines.copy(1);
    let began = numbers(&copy, "live.oalog", false)[0];
    say(format!("two machines: the copy began at file {began}"));
    assert!(began >= 2 && !copy.join("live.oalog").exists(), "{began}");
    next_sign_in(&machines, 1, &mut signed, &mut seq);
    kill(&mut two);
    until("ALONE", || machines.site.says("1", "alone 1"));
    let newest = || numbers(&copy, "live.oalog", true).last().copied().unwrap();
    let before = newest();
    until("a newer state", || newest() > before);
    let sent = newest();
    let (again, mut two) = {
        let own = machines.folder(life + 1);
        let followed = copy.join("live.oalog");
        let args = [
            "--standby",
            followed.to_str().unwrap(),
            own.to_str().unwrap(),
        ];
        machines.life(2, &args)
    };
    machines.site.in_step();
    let from = numbers(&machines.folder(again), "session.oalog", false)[0];
    say(format!(
        "two machines: the standby started again began at file {from}, the newest sent was {sent}"
    ));
    assert!(from >= sent && from > began, "{from} {sent} {began}");
    next_sign_in(&machines, 1, &mut signed, &mut seq);
    machines.lose(1, &mut one, &mut two);
    assert_eq!(
        lacks(&machines.folder(again), &signed),
        Vec::<String>::new()
    );
    next_sign_in(&machines, again, &mut signed, &mut seq);
}

/// Replays the log at `log` from the first record of its session, over the folders its list names, against the
/// evidence each engine wrote; the records compared. The runtime is built as the engines' was, with their
/// `controllers`.
fn replayed(log: &Path, scratch: &Path, controllers: &Path) -> usize {
    std::fs::create_dir(scratch).unwrap();
    let mut runtime = served_runtime(LoadVariant::Conus, true).unwrap();
    let mut take = |_: &mut Vec<FromDisplay>| {};
    let model = ModelSource::Synthetic;
    Console::new(&mut runtime, model, Some(controllers), &mut take).unwrap();
    let live = open_evidence(&evidence_path(log)).unwrap();
    let mut side = InputSide::in_dir(scratch);
    replay_check(&mut runtime, &mut side, open_log(log).unwrap(), live).unwrap()
}

// Derivation: engine 1 is lost and engine 2 serves, with a log that began at a state; engine 1 comes back with
// nothing as its standby, engine 2 is lost and engine 1 serves; and once more the other way. Three switches. The
// last engine's chain has every sign-in of the session, and its log, with the lists of the files before it,
// replays from the first record to the live evidence: the last picture too.
// REQ: OA-REG-151, OA-REG-156, OA-REG-144
#[test]
fn seat_two_machines_three_switches_lose_no_entry_and_the_record_replays_whole() {
    let _one_at_a_time = alone();
    let mut machines = Machines::new("switches", "4");
    let (mut signed, mut seq) = (Vec::new(), 0);
    let mut serving = machines.first();
    let mut at = 1;
    until("a state", || {
        !numbers(&machines.folder(1), "live.oalog", true).is_empty()
    });
    for engine in [2, 1, 2] {
        next_sign_in(&machines, at, &mut signed, &mut seq);
        let (life, mut standby) = machines.follow(engine, at);
        let copy = machines.copy(at);
        let began = numbers(&copy, Machines::name(at), false)[0];
        say(format!(
            "two machines: the copy of life {at} began at file {began}"
        ));
        assert!(began >= 1, "{began}");
        next_sign_in(&machines, at, &mut signed, &mut seq);
        machines.lose(at, &mut serving, &mut standby);
        (serving, at) = (standby, life);
    }
    next_sign_in(&machines, at, &mut signed, &mut seq);
    assert_eq!(lacks(&machines.folder(at), &signed), Vec::<String>::new());
    serving.tell("close");
    let _ = rest(&mut serving);
    let log = machines.folder(at).join(Machines::name(at));
    let dir = &machines.site.dir;
    let records = replayed(&log, &dir.join("replay"), &dir.join("controllers"));
    say(format!(
        "two machines: {records} records replayed from the first, three switches, {} sign-ins",
        signed.len()
    ));
}

/// Entries for 40 s at engine 1 with a standby in step, over a link of the logs of `rate` bytes a second, with
/// states each `every` seconds. A rate of 0 is taken from the size of the first state: a quarter of it in 5 s.
/// The line of the frames that waited, and the rate.
fn waits_over_a_slow_link(every: &str, rate: u64) -> (String, u64) {
    let mut machines = Machines::new(&format!("slow-{every}"), every);
    let mut one = machines.first();
    let folder = machines.folder(1);
    let states = || numbers(&folder, "live.oalog", true);
    let rate = if rate == 0 {
        until("a state", || !states().is_empty());
        let state = folder.join(format!("live.oalog.{:06}.state", states()[0]));
        std::fs::metadata(state).unwrap().len() / 20
    } else {
        rate
    };
    // The standby joins over the slow link: the sender knows it from the first piece.
    machines.slow = rate;
    let (_, mut two) = machines.stand_by(2, 1);
    timed("in step", || {
        machines.site.says("1", "alone 0") && machines.site.says("2", "alone 0")
    });
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&accepted);
    let socket = machines.site.dir.join("d1.sock");
    let entering =
        std::thread::spawn(move || entries(&mut connect(&socket), &theirs, Duration::ZERO));
    let before = states().len();
    std::thread::sleep(Duration::from_secs(40));
    let made = states().len() - before;
    let alone = machines.site.says("1", "alone 1");
    one.tell("close");
    let said = rest(&mut one);
    entering.join().unwrap();
    kill(&mut two);
    let held = said.iter().find(|line| line.starts_with("held")).unwrap();
    say(format!(
        "two machines: states each {every} s ({made} made), link {rate} bytes a second, ALONE at the end \
         {alone}, {} entries: {held}",
        accepted.lock().unwrap().len()
    ));
    (held.clone(), rate)
}

/// The number that follows `name` on the line of the frames that waited.
fn held_number(line: &str, name: &str) -> u64 {
    let cell = line.split('\t').find_map(|cell| cell.strip_prefix(name));
    cell.unwrap().trim().parse().unwrap()
}

// Derivation: the link carries a quarter of a state in 5 s, so a state is 20 s on its way, and states are made
// each 10 s: one is on its way all the time. The sender has a piece or two of 4 KiB in the link ahead of a log
// byte, which this link carries in about 100 ms: no frame waits longer than without a state by more than that and
// the play between two runs on a loaded machine. With 64 KiB ahead of it a frame waited 1.5 s here and was given up.
// REQ: OA-REG-151, OA-REG-157
#[test]
fn seat_two_machines_no_frame_waits_longer_for_a_state_on_its_way() {
    let _one_at_a_time = alone();
    let (with, rate) = waits_over_a_slow_link("10", 0);
    let (without, _) = waits_over_a_slow_link("900", rate);
    for (name, play) in [("longest ms ", 600), ("given up ", 0)] {
        let (with, without) = (held_number(&with, name), held_number(&without, name));
        assert!(
            with <= without + play,
            "{name}{with} with, {without} without"
        );
    }
}

/// As [`until`], for the parts of a measurement that take minutes: the time it took.
fn timed(what: &str, mut there: impl FnMut() -> bool) -> u128 {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < Duration::from_secs(600), "not: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
    start.elapsed().as_millis()
}

// How long an empty engine takes to stand by a session about 15 minutes old at 10,000 aircraft, in its parts,
// and how long a frame then waits for the copy over 330 s of entries, in which a state of the session, sent
// whole, is on its way. No bound: a measurement.
#[test]
#[ignore = "a measurement; run in release"]
fn seat_two_machines_how_long_an_empty_engine_takes_to_stand_by() {
    let _one_at_a_time = alone();
    let mut machines = Machines::new("join", "300");
    machines.site.load = vec!["--aircraft", "10000", "--variant", "conus", "--render"];
    // The first 900 s of the session at 40 ms a second, so that it is 15 minutes old in under a minute.
    let more = ["--feed-fast", "40", "900"].map(String::from);
    machines.site.more.extend(more);
    machines.last = "3000";
    let mut one = machines.first();
    let folder = machines.folder(1);
    let states = || numbers(&folder, "live.oalog", true);
    timed("three states", || states().len() >= 3);
    let state = folder.join(format!("live.oalog.{:06}.state", states()[2]));
    let size = std::fs::metadata(state).unwrap().len();
    let begun = Instant::now();
    let (life, mut two) = machines.stand_by(2, 1);
    let sent = begun.elapsed().as_millis();
    let own = machines.folder(life);
    timed("the state read", || {
        !numbers(&own, "session.oalog", false).is_empty()
    });
    let read = begun.elapsed().as_millis();
    timed("in step", || {
        machines.site.says("1", "alone 0") && machines.site.says("2", "alone 0")
    });
    let in_step = begun.elapsed().as_millis();
    say(format!(
        "two machines: state of {size} bytes; the copy begun after {sent} ms, the state read after \
         {read} ms, ALONE over after {in_step} ms"
    ));
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&accepted);
    let socket = machines.site.dir.join("d1.sock");
    let entering =
        std::thread::spawn(move || entries(&mut connect(&socket), &theirs, Duration::ZERO));
    let before = states().len();
    std::thread::sleep(Duration::from_secs(330));
    let made = states().len() - before;
    one.tell("close");
    let said = rest(&mut one);
    entering.join().unwrap();
    kill(&mut two);
    let held = said.iter().find(|line| line.starts_with("held")).unwrap();
    say(format!(
        "two machines: {made} states made and sent, {} entries accepted: {held}",
        accepted.lock().unwrap().len()
    ));
}
