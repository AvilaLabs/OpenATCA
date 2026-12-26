#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Two engines with seats and a witness (OA-REG-144), each engine a process, over relays of the test that
//! are cut. Every gap is printed.

mod common;

use common::switches::{connect, enter, next_frame, send};
use common::{now, signal, Engine, SMALL};
use oa_display_interface as dif;
use oa_display_stream::Client;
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

/// A link: what connects through it is carried, each piece after the delay, until the link is cut.
#[derive(Clone, Default)]
struct Link(Arc<AtomicBool>, Arc<AtomicU64>);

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
        let (cut, late) = (Arc::clone(&self.0), Arc::clone(&self.1));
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
                match from.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(read) => {
                        let due =
                            Instant::now() + Duration::from_millis(late.load(Ordering::SeqCst));
                        if on_the_way.send((due, bytes[..read].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    _ => break,
                }
            }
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

/// Which of `names` the entry chain of the engine that stood by does not have as signed in. Its log is no
/// proof: it has the request before the entry is accepted.
fn lacks(site: &Site, names: &[String]) -> Vec<String> {
    let chain = site.dir.join("own").join("entry-audit.log");
    let mut records = Vec::new();
    if chain.exists() {
        let end = oa_audit_log::shell::chain_end(&chain).unwrap();
        oa_audit_log::shell::read_records(&chain, end.verified.checkpoint, &mut |record| {
            let details = &record.event.details[..usize::from(record.event.details_len)];
            records.push(String::from_utf8_lossy(details).into_owned());
        })
        .unwrap();
    }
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
    let lacking = lacks(&site, &accepted);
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
    let cut = Instant::now();
    log.cut(true);
    until("ALONE", || site.says("1", "alone 1"));
    let took = cut.elapsed();
    say(format!(
        "two folders: ALONE {} ms after the link was cut",
        took.as_millis()
    ));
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
            let lacking = lacks(&site, &["C042".into()]);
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
            _ => {
                two.tell("switch");
                one.tell("switch");
                one.tell("close");
            }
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
