#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

//! The frames of a served session offered to displays (OA-DIF-056).

mod common;

use common::{now, signal, Engine, Session, SMALL};
use oa_display_kit::{DisplayUnderTest, Reply};
use oa_display_kit_reference::reference_display;
use oa_display_stream::{serve_display, Client, FromEngine};
use oa_reference_adapter::ReferenceDisplay;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{sleep, JoinHandle};
use std::time::{Duration, Instant};

/// The cutoffs of the feed, one a second: of one switch, and of a session with three.
const LAST: &str = "40";
const LONG: &str = "900";
/// The longest a switch may leave a display without a new frame (row w5-04).
const GAP_LIMIT: Duration = Duration::from_secs(5);
/// An engine that has taken over numbers its frames this far past any the old one gave (OA-REG-109).
const NEW_ENGINE: u64 = 1 << 20;

/// A figure, on the error stream itself: the harness keeps what a passing test prints.
macro_rules! say {
    ($($cell:tt)*) => {{
        let mut err = std::io::stderr();
        writeln!(err, $($cell)*).unwrap();
    }};
}

/// The number an encoded frame has, and its receipt second.
fn number_of(frame: &[u8]) -> (u64, i64) {
    let header = oa_display_interface::decode(frame).unwrap().0.header;
    (header.sequence, header.engine_time_ns / 1_000_000_000)
}

/// The next frame a display is sent, the newest as it connects or one just made; none at the stream's end.
fn next_frame(client: &mut Client) -> Option<Vec<u8>> {
    match client.receive() {
        Ok(Some(FromEngine::Frame { frame, .. } | FromEngine::Newest { frame, .. })) => Some(frame),
        _ => None,
    }
}

/// The number of the next frame a display is sent.
fn number(client: &mut Client) -> u64 {
    number_of(&next_frame(client).unwrap()).0
}

fn connect(path: &Path) -> Client {
    let begun = Instant::now();
    loop {
        if let Ok(client) = Client::connect(path, 1) {
            return client;
        }
        assert!(begun.elapsed() < Duration::from_secs(20));
        sleep(Duration::from_millis(20));
    }
}

fn scratch(name: &str) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("oa-displays-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    (dir, now())
}

// Derivation: the engine that lives keeps its path from a second one, which ends with exit 1. The standby
// has the path of the engine it follows, and opens it once that is killed; its first frame's number is
// past any the old one gave by 2^20 and the time absent (OA-REG-109), so a display takes it as new.
// REQ: OA-DIF-056
#[test]
fn a_display_hears_the_engine_that_serves_and_then_the_standby_at_the_same_path() {
    let (dir, from) = scratch("switch");
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (log, own, path) = (at("live.oalog"), at("own"), at("s.sock"));
    let mut live = Engine::start(&["--serve", &log, "--displays", &path], &SMALL, &from, LAST);
    assert_eq!(
        live.line("offers").unwrap(),
        format!("offers\tframes to displays at {path}")
    );
    let mut display = connect(Path::new(&path));
    let mut last = number(&mut display);
    let second = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(["--serve", &at("other.oalog"), "--displays", &path])
        .args(["--feed-from", &from, "--seconds", LAST])
        .args(SMALL)
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1));
    let said = String::from_utf8(second.stderr).unwrap();
    assert!(
        said.contains("an engine that lives answers there"),
        "{said}"
    );
    let args = ["--standby", &log, &own, "--displays", &path];
    let mut standby = Engine::start(&args, &SMALL, &from, LAST);
    // In step: its own log has caught the live one up. Looked at in the quiet between two cutoffs, since as a
    // frame arrives the live log may just have grown, every time.
    let length = |path: &str| std::fs::metadata(path).map_or(0, |found| found.len());
    let copy = format!("{own}/session.oalog");
    loop {
        sleep(Duration::from_millis(400));
        let lengths = (length(&copy), length(&log));
        if lengths.0 >= lengths.1 {
            break;
        }
        let frame = next_frame(&mut display);
        assert!(
            frame.is_some(),
            "the standby's log never had all of the live one's: {lengths:?}"
        );
        last = number_of(&frame.unwrap()).0;
    }
    last = last.max(number(&mut display));
    live.child.kill().unwrap();
    let killed = Instant::now();
    while let Some(frame) = next_frame(&mut display) {
        last = number_of(&frame).0;
    }
    let first = loop {
        // The dead engine's socket refuses a display until the standby has the path.
        let mut display = connect(Path::new(&path));
        if let Some(frame) = next_frame(&mut display) {
            break number_of(&frame).0;
        }
    };
    say!(
        "killed to the first frame at a display\t{} ms",
        killed.elapsed().as_millis()
    );
    assert!(first > last + NEW_ENGINE, "{first} after {last}");
    assert!(standby.line("frame").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the display showed at one look: the milliseconds since the last frame of a new number arrived, how
/// many such frames there were, that number, and whether the notice stood.
#[derive(Clone, Copy, Debug, Default)]
struct Look {
    since_ms: u128,
    taken: u64,
    number: u64,
    notice: bool,
}

/// A frame of a new number as it reached the display, before it was drawn.
#[derive(Clone, Copy, Debug)]
struct Arrival {
    number: u64,
    second: i64,
    /// Its aircraft and its bytes.
    size: (usize, usize),
    at: Instant,
}

/// The reference display on the stream at a path, by its own clock, on a thread of its own from one start to
/// the end of the test. Every look and every arrival is kept.
struct Watch {
    looks: Arc<Mutex<Vec<Look>>>,
    arrivals: Arc<Mutex<Vec<Arrival>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct Numbered {
    display: ReferenceDisplay,
    seen: Look,
    last: Instant,
    arrivals: Arc<Mutex<Vec<Arrival>>>,
}

impl DisplayUnderTest for Numbered {
    fn present(&mut self, frame: &[u8]) -> Reply {
        self.came(frame, Instant::now());
        self.display.present(frame)
    }

    fn present_late(&mut self, frame: &[u8], late_ns: u64) -> Option<Reply> {
        let at = Instant::now();
        let reply = self.display.present_late(frame, late_ns)?;
        self.came(frame, at);
        Some(reply)
    }
}

impl Numbered {
    /// Notes a frame that came at `at`.
    fn came(&mut self, frame: &[u8], at: Instant) {
        let (number, second) = number_of(frame);
        if number != self.seen.number {
            (self.seen.number, self.last) = (number, at);
            self.seen.taken += 1;
            let aircraft = oa_display_interface::decode(frame).unwrap().0.tracks.len();
            let arrival = Arrival {
                number,
                second,
                size: (aircraft, frame.len()),
                at,
            };
            self.arrivals.lock().unwrap().push(arrival);
        }
    }
}

impl Watch {
    fn start(path: &str) -> Self {
        let mut watch = Self {
            looks: Arc::default(),
            arrivals: Arc::default(),
            stop: Arc::default(),
            thread: None,
        };
        let (looks, stop) = (Arc::clone(&watch.looks), Arc::clone(&watch.stop));
        let (path, arrivals) = (PathBuf::from(path), Arc::clone(&watch.arrivals));
        watch.thread = Some(std::thread::spawn(move || {
            let began = Instant::now();
            let mut display = Numbered {
                display: reference_display().unwrap(),
                seen: Look::default(),
                last: began,
                arrivals,
            };
            serve_display(&path, 1, &mut display, |display| {
                let clock = u64::try_from(began.elapsed().as_nanos()).unwrap();
                display.display.at(clock);
                looks.lock().unwrap().push(Look {
                    since_ms: display.last.elapsed().as_millis(),
                    notice: display.display.silence().unwrap().shown,
                    ..display.seen
                });
                !stop.load(Ordering::Acquire)
            });
        }));
        watch
    }

    fn look(&self) -> Look {
        self.looks
            .lock()
            .unwrap()
            .last()
            .copied()
            .unwrap_or_default()
    }

    fn wait(&self, what: &str, done: impl Fn(Look) -> bool) {
        let begun = Instant::now();
        while !done(self.look()) {
            assert!(
                begun.elapsed() < Duration::from_secs(30),
                "waited for {what}"
            );
            sleep(Duration::from_millis(5));
        }
    }

    /// The last frame of an engine and the first of the next, for each engine that has taken over.
    fn switches(&self) -> Vec<(Arrival, Arrival)> {
        let arrivals = self.arrivals.lock().unwrap();
        let pairs = arrivals.windows(2).map(|pair| (pair[0], pair[1]));
        pairs
            .filter(|(old, new)| new.number > old.number + NEW_ENGINE)
            .collect()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// Derivation: the display is started once and nothing tells it of the switch. The killed engine's standby is
// in step, so its first frames come inside the display's 5 s and the notice never stands; when the standby is
// killed as well nothing comes, and the notice stands from 5 s after the last frame, seen at the next look.
// REQ: OA-DIF-057
#[test]
fn a_display_over_a_killed_engine_says_nothing_when_a_standby_comes_and_the_age_when_none_does() {
    let (dir, from) = scratch("watch");
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (log, own, path) = (at("live.oalog"), at("own"), at("s.sock"));
    let mut live = Engine::start(&["--serve", &log, "--displays", &path], &SMALL, &from, LAST);
    let display = Watch::start(&path);
    display.wait("the first frame", |look| look.taken > 0);
    let first = display.looks.lock().unwrap().len();
    let args = ["--standby", &log, &own, "--displays", &path];
    let mut standby = Engine::start(&args, &SMALL, &from, LAST);
    let length = |path: &str| std::fs::metadata(path).map_or(0, |found| found.len());
    let copy = format!("{own}/session.oalog");
    display.wait("the standby", |_| {
        length(&copy) > 0 && length(&copy) >= length(&log)
    });
    live.child.kill().unwrap();
    let old = display.look().number;
    display.wait("the standby's frames", |look| {
        look.number > old + NEW_ENGINE + 1
    });
    let over: Vec<Look> = display
        .looks
        .lock()
        .unwrap()
        .drain(..)
        .skip(first)
        .collect();
    let gap = over.iter().map(|look| look.since_ms).max().unwrap();
    say!("the longest the display was without a new frame\t{gap} ms");
    assert!(over.iter().all(|look| !look.notice), "{gap} ms");
    standby.child.kill().unwrap();
    display.wait("the notice", |look| look.notice);
    let quiet = display.looks.lock().unwrap().clone();
    // A look comes every 100 ms, and later on a machine with much else to do.
    assert!(
        quiet
            .iter()
            .all(|look| look.notice || look.since_ms < 5_500),
        "{quiet:?}"
    );
    assert!(display.look().since_ms >= 4_900, "{:?}", display.look());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One switch of a supervised session.
#[derive(Clone, Copy, Debug)]
struct Switch {
    how: &'static str,
    /// From the last frame of the old engine to the first of the new one: as they reached the display, and
    /// as the engines made them.
    shown: Duration,
    made_ms: i64,
    /// The cutoffs the display has no frame of.
    unseen: i64,
}

/// How an engine is lost, in the order it happens in a session.
const HOW: [&str; 3] = ["hang", "kill", "order"];

/// Reads on until engine `standby` has the last cutoff the one before it showed; false when it has not
/// inside `limit`.
fn in_step(session: &mut Session, standby: usize, limit: Duration) -> bool {
    let (begun, live, standby) = (
        Instant::now(),
        (standby - 1).to_string(),
        standby.to_string(),
    );
    let mut shown = None;
    session.until(|cells| match cells {
        _ if begun.elapsed() > limit => Some(false),
        [from, "frame", _, second, ..] if *from == live => {
            shown = second.parse::<i64>().ok();
            None
        }
        [from, "follows", second, ..] if *from == standby => {
            (shown.is_some() && second.parse::<i64>().ok() >= shown).then_some(true)
        }
        _ => None,
    })
}

/// A supervised session of `load` whose engine hangs, whose next is killed and whose third is closed by an
/// order, each `into` a cutoff's second, seen by one display that is started once.
fn switch_by_switch(load: &[&str], into: Duration) -> Vec<Switch> {
    let (dir, _) = scratch("switches");
    let path = dir.join("s.sock").to_str().unwrap().to_owned();
    let display = Watch::start(&path);
    let mut session = Session::start(&dir.join("engines"), &["--displays", &path], load, LONG);
    let mut switches = Vec::new();
    for (live, how) in HOW.into_iter().enumerate() {
        let standby = live + 1;
        assert!(
            in_step(&mut session, standby, Duration::from_secs(120)),
            "no standby for the {how}"
        );
        let mut last = session.frame_of(live);
        sleep(into);
        match how {
            "hang" => assert!(signal("-STOP", &session.engines[live])),
            "kill" => assert!(signal("-KILL", &session.engines[live])),
            _ => session.supervisor.tell("switch"),
        }
        let (old, new) = (live.to_string(), standby.to_string());
        let first = session.until(|cells| match cells {
            [from, "frame", _, second, made, ..] if *from == old || *from == new => {
                let frame = (second.parse().unwrap(), made.parse().unwrap());
                if *from == new {
                    return Some(frame);
                }
                last = frame;
                None
            }
            [said] => {
                assert!(!said.starts_with("SWITCH REFUSED"));
                None
            }
            _ => None,
        });
        display.wait("the new engine's frame", |_| {
            display.switches().len() == standby
        });
        let (before, after) = display.switches()[live];
        switches.push(Switch {
            how,
            shown: after.at - before.at,
            made_ms: first.1 - last.1,
            unseen: after.second - before.second - 1,
        });
    }
    let looks = display.looks.lock().unwrap().clone();
    let first = looks.iter().position(|look| look.taken > 0).unwrap();
    assert!(
        looks[first..].iter().all(|look| !look.notice),
        "{switches:?}"
    );
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
    switches
}

// Derivation: every engine offers its frames at the one path its supervisor was given, so a display started
// once sees each of the three switches as a gap in the frames and no more. The slowest is the hang: 2.5 s
// until the supervisor ends it and up to 1 s to the next cutoff, and 1 s more when that frame came before
// the display was back.
// REQ: OA-DIF-056, OA-REG-140
#[test]
fn a_display_sees_every_switch_of_a_supervised_session_inside_the_limit() {
    for switch in switch_by_switch(&SMALL, Duration::ZERO) {
        say!("{switch:?}");
        assert!(switch.shown < GAP_LIMIT, "{switch:?}");
    }
}

/// Whether two engines and a display hold a session of `load` on this machine: the standby comes into step
/// inside a minute, and then ten cutoffs are each shown inside half a second. Says what it saw.
fn holds(load: &[&str]) -> bool {
    let (dir, _) = scratch("holds");
    let path = dir.join("s.sock").to_str().unwrap().to_owned();
    let display = Watch::start(&path);
    let mut session = Session::start(&dir.join("engines"), &["--displays", &path], load, LONG);
    let joined = in_step(&mut session, 1, Duration::from_secs(60));
    let mut late_ms = Vec::new();
    while joined && late_ms.len() < 10 {
        let (second, made) = session.frame_of(0);
        late_ms.push(made - (session.from + second) * 1_000);
    }
    let taken = display.look().taken;
    let size = display
        .arrivals
        .lock()
        .unwrap()
        .last()
        .map(|last| last.size);
    say!("the last frame shown, aircraft and bytes\t{size:?}");
    say!("size\t{load:?}\tin step {joined}\tframe after its cutoff, ms {late_ms:?}\tshown {taken}");
    drop((session, display));
    let _ = std::fs::remove_dir_all(&dir);
    joined && taken >= 10 && late_ms.iter().all(|ms| *ms < 500)
}

/// Says the least, the middle and the most of `values`, in milliseconds.
fn spread(what: &str, mut values: Vec<i64>) {
    values.sort_unstable();
    let at = |index: usize| values[index];
    say!(
        "{what}\tof {}\tleast {}\tmiddle {}\tmost {}",
        values.len(),
        at(0),
        at(values.len() / 2),
        at(values.len() - 1)
    );
}

// The gap a display sees over a hang, a kill and an ordered switch, 30 of each, at moments spread evenly over
// the second between two cutoffs, each three in a session of their own, at the largest load of four that
// this machine holds.
#[test]
#[ignore = "a measurement of half an hour; run in release"]
fn the_gap_a_display_sees_over_thirty_switches_of_each_kind() {
    const ROUNDS: u64 = 30;
    say!("cores\t{:?}", std::thread::available_parallelism());
    let load = ["10000", "5000", "2500", "1000"]
        .map(|aircraft| ["--aircraft", aircraft, "--variant", "conus", "--render"])
        .into_iter()
        .find(|load| holds(load))
        .unwrap();
    let mut switches = Vec::new();
    for round in 0..ROUNDS {
        let into = Duration::from_millis(round * 1_000 / ROUNDS);
        for switch in switch_by_switch(&load, into) {
            say!("round {round}\tinto {into:?}\t{switch:?}");
            switches.push(switch);
        }
    }
    say!("load\t{load:?}");
    for how in HOW {
        let of = |value: fn(&Switch) -> i64| {
            let kind = switches.iter().filter(|switch| switch.how == how);
            kind.map(value).collect::<Vec<_>>()
        };
        let shown = |switch: &Switch| i64::try_from(switch.shown.as_millis()).unwrap();
        spread(&format!("{how}, at the display, ms"), of(shown));
        spread(
            &format!("{how}, at the engines, ms"),
            of(|switch| switch.made_ms),
        );
        spread(
            &format!("{how}, cutoffs not seen"),
            of(|switch| switch.unseen),
        );
    }
    assert!(switches.iter().all(|switch| switch.shown < GAP_LIMIT));
}

/// The load of the measurement of row w5-04.
const TEN_THOUSAND: [&str; 5] = ["--aircraft", "10000", "--variant", "conus", "--render"];

/// A session of ten thousand that begins at about cutoff `begins` of its load and is fed for 80 more, as
/// one display sees it: every second the engine made a frame for has an arrival. Says the engine's lines
/// and the arrivals from 15 cutoffs on.
fn every_frame_arrives_from(begins: i64) {
    // Two sessions of this size at once would slow each other.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let (dir, now) = scratch(&format!("leg-{begins}"));
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (log, path) = (at("live.oalog"), at("s.sock"));
    let feed_from = (now.parse::<i64>().unwrap() - begins).to_string();
    let display = Watch::start(&path);
    let args = ["--serve", &log, "--displays", &path];
    let last = (begins + 80).to_string();
    let mut engine = Engine::start(&args, &TEN_THOUSAND, &feed_from, &last);
    let (shown_from, mut second, mut made) = (begins + 15, 0, Vec::new());
    for line in engine.lines.by_ref().map_while(Result::ok) {
        let cells: Vec<&str> = line.split('\t').collect();
        if let ["frame", _, at, ..] = cells[..] {
            second = at.parse().unwrap();
            made.push(second);
        }
        if second >= shown_from || !matches!(cells[0], "frame" | "refused") {
            say!("{line}");
        }
    }
    // What the engine wrote last may still be on its way to the display.
    sleep(Duration::from_secs(5));
    let arrivals = display.arrivals.lock().unwrap().clone();
    drop(display);
    for arrival in arrivals.iter().filter(|a| a.second >= shown_from) {
        let (aircraft, bytes) = arrival.size;
        say!(
            "arrival\t{}\t{}\t{aircraft}\t{bytes}",
            arrival.second,
            arrival.number
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    let first = arrivals.first().unwrap().second;
    let newest = arrivals.last().unwrap().second;
    let arrived: Vec<i64> = arrivals.iter().map(|a| a.second).collect();
    let missing: Vec<i64> = made
        .iter()
        .copied()
        .filter(|s| (first..=newest).contains(s) && !arrived.contains(s))
        .collect();
    assert!(missing.is_empty(), "no arrival for seconds {missing:?}");
    // A gap that lasts to the end of the feed is a gap too.
    let ended = *made.last().unwrap();
    assert!(
        newest >= ended - 5,
        "last arrival {newest}, last frame {ended}"
    );
}

// Derivation: every aircraft of the load starts its leg again at second 3,600, 20 cutoffs after this
// session begins. A display that loses no frame has one for every second the engine made one.
// REQ: OA-DIF-056
#[test]
#[ignore = "two minutes of ten thousand aircraft; run in release"]
fn a_display_through_the_start_of_the_next_leg() {
    every_frame_arrives_from(3_580);
}

// Derivation: the same session half a leg earlier, where no aircraft starts again.
// REQ: OA-DIF-056
#[test]
#[ignore = "two minutes of ten thousand aircraft; run in release"]
fn a_display_as_long_without_the_start_of_the_next_leg() {
    every_frame_arrives_from(1_780);
}

// REQ: OA-DIF-056
#[test]
fn an_engine_given_no_path_says_that_it_offers_no_frames() {
    let (dir, from) = scratch("none");
    let log = dir.join("live.oalog");
    let mut live = Engine::start(&["--serve", log.to_str().unwrap()], &SMALL, &from, LAST);
    assert_eq!(
        live.line("offers").unwrap(),
        "offers\tno frames to displays"
    );
    assert!(live.line("frame").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
