//! A display that stays over the switches of a supervised session, the switches themselves, and the
//! entries a second display makes.

use super::{now, signal, Session};
use oa_display_interface as dif;
use oa_display_kit::{DisplayUnderTest, Reply};
use oa_display_kit_reference::reference_display;
use oa_display_stream::{serve_display, Client, FromEngine};
use oa_reference_adapter::ReferenceDisplay;
use oa_regional_measure::serving::served_runtime;
use oa_regional_measure::serving_feed::{cutoffs, Hearer, Source};
use oa_regional_session::durable_sync::Pacing;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::entry_request::parse_request;
use oa_regional_session::input_log::LogInput;
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::runtime::regional_adaptation_sha256;
use oa_regional_session::scale_load::LoadVariant;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The cutoffs of the feed, one a second, of a session with several switches.
pub const LONG: &str = "900";
/// The longest a switch may leave a display without a new frame (row w5-04).
pub const GAP_LIMIT: Duration = Duration::from_secs(5);
/// An engine that has taken over numbers its frames this far past any the old one gave (OA-REG-109).
pub const NEW_ENGINE: u64 = 1 << 20;
/// The longest an entry is waited for.
const ANSWER: Duration = Duration::from_secs(30);

/// A figure, on the error stream itself: the harness keeps what a passing test prints.
#[macro_export]
macro_rules! say {
    ($($cell:tt)*) => {{
        use std::io::Write as _;
        let mut err = std::io::stderr();
        writeln!(err, $($cell)*).unwrap();
    }};
}

/// The number an encoded frame has, and its receipt second.
pub fn number_of(frame: &[u8]) -> (u64, i64) {
    let header = dif::decode(frame).unwrap().0.header;
    (header.sequence, header.engine_time_ns / 1_000_000_000)
}

/// The next frame a display is sent, the newest as it connects or one just made; none at the stream's end.
pub fn next_frame(client: &mut Client) -> Option<Vec<u8>> {
    match client.receive() {
        Ok(Some(FromEngine::Frame { frame, .. } | FromEngine::Newest { frame, .. })) => Some(frame),
        _ => None,
    }
}

pub fn connect(path: &Path) -> Client {
    let begun = Instant::now();
    loop {
        if let Ok(client) = Client::connect(path, 1) {
            return client;
        }
        assert!(begun.elapsed() < Duration::from_secs(20));
        sleep(Duration::from_millis(20));
    }
}

/// Sends the entry `line` as number `seq` with the claim given.
pub fn send(client: &mut Client, seq: u64, line: &str, claim: (u32, [u8; 8])) {
    let mut bytes = Vec::new();
    let request = parse_request(line, seq, claim.0, claim.1).unwrap();
    dif::encode_request(&request, &mut bytes).unwrap();
    client.send_request(&bytes).unwrap();
}

/// The final state and words of entry `seq`, from the frames that follow.
pub fn answer(client: &mut Client, seq: u64) -> (u8, String) {
    let begun = Instant::now();
    while begun.elapsed() < ANSWER {
        let Some(frame) = next_frame(client) else {
            panic!("entry {seq}: the engine is gone");
        };
        let frame = dif::decode(&frame).unwrap().0;
        let waits = [dif::ENTRY_RECORDING, dif::ENTRY_RECORDING_LATE];
        let of = |it: &&dif::EntryResult| it.entry_seq == seq && !waits.contains(&it.state);
        if let Some(result) = frame.entries.iter().find(of) {
            return (result.state, result.text.as_str().to_owned());
        }
    }
    panic!("entry {seq}: no answer");
}

/// Makes the entry `line` as number `seq` with the claim given, and returns its final state and words.
pub fn enter(client: &mut Client, seq: u64, line: &str, claim: (u32, [u8; 8])) -> (u8, String) {
    send(client, seq, line, claim);
    answer(client, seq)
}

/// What a frame says that two runs of one feed must agree on: where every track is, every flight's
/// ownership and handoff, the alerts that are open and those that sound.
#[derive(Debug, Default)]
pub struct Picture {
    pub tracks: [u8; 32],
    pub flights: Vec<dif::FlightRecord>,
    pub alerts: BTreeSet<(u8, u32, u32, i64)>,
    /// The alerts, by the same names, of the sounds due.
    pub sounds: BTreeSet<Sound>,
}

impl Picture {
    pub fn of(frame: &dif::PresentationFrame) -> Self {
        let places = frame.tracks.iter();
        let places: Vec<_> = places
            .map(|t| (t.key, t.lat_e7, t.lon_e7, t.altitude_ft))
            .collect();
        let alerts = frame.alerts.iter();
        let sounds = frame.aural.iter().filter(|e| e.phase != dif::AURAL_STOP);
        Self {
            tracks: oa_sha256::sha256(format!("{places:?}").as_bytes()),
            flights: frame.flights.clone(),
            alerts: alerts
                .map(|a| (a.net, a.key_a, a.key_b, a.start_ns))
                .collect(),
            sounds: sounds
                .map(|e| (e.net, e.key_a, e.key_b, e.alert_start_ns))
                .collect(),
        }
    }
}

/// An alert's sound, by the names of [`Picture::alerts`].
pub type Sound = (u8, u32, u32, i64);

/// How many sounds were given twice: a display had one, and was later given it again for a second at
/// which the run nobody interrupts has it due no more. `shown` is each frame's second and sounds, in
/// the order taken.
pub fn given_twice<'a>(
    shown: impl IntoIterator<Item = (i64, &'a BTreeSet<Sound>)>,
    reference: &BTreeMap<i64, Picture>,
) -> usize {
    let (mut had, mut again) = (BTreeSet::new(), BTreeMap::new());
    for (second, sounds) in shown {
        let due = reference.get(&second);
        for sound in sounds {
            if due.is_some_and(|due| !due.sounds.contains(sound)) {
                again.entry(*sound).or_insert_with(|| had.contains(sound));
            }
        }
        had.extend(sounds.iter().copied());
    }
    again.values().filter(|twice| **twice).count()
}

/// What the run nobody interrupts has at each receipt second, for the `count` cutoffs from `from_s` of
/// the clip. It steps the batches the engines hear through a log of its own, as they do.
pub fn uninterrupted(clip: &Path, from_s: u32, count: u32) -> BTreeMap<i64, Picture> {
    let (dir, _) = scratch("reference");
    let mut runtime = served_runtime(LoadVariant::Conus, true).unwrap();
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut log = FileLog::create(&dir.join("log"), adaptation).unwrap();
    log.set_pacing(Pacing::Unpaced);
    oa_regional_session::input_log_audit::start(&mut log, &mut runtime).unwrap();
    let (mut run, origin) = (BTreeMap::new(), Instant::now());
    let source = Source::Clip {
        path: clip.to_path_buf(),
        from_s,
    };
    let mut wanted = |_: u32| true;
    let mut take = |batch: oa_regional_session::ReceiptBatch| {
        let second = batch.receipt_ns / 1_000_000_000;
        let stamp = Stamp {
            wall_ms: now_ms(),
            monotonic_ns: u64::try_from(origin.elapsed().as_nanos()).unwrap(),
        };
        let applied = log.apply(&mut runtime, &LogInput::Step { batch, stamp });
        assert!(applied.frame.is_some(), "{}", applied.evidence.line());
        run.insert(second, Picture::of(runtime.presentation_frame().unwrap()));
        true
    };
    let hearer = Hearer {
        wanted: &mut wanted,
        take: &mut take,
    };
    cutoffs(&source, count, hearer).unwrap();
    log.finish();
    let _ = std::fs::remove_dir_all(dir);
    run
}

/// What the display showed at one look: the milliseconds since the last frame of a new number arrived, how
/// many such frames there were, that number, and whether the notice stood.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    pub since_ms: u128,
    pub taken: u64,
    pub number: u64,
    pub notice: bool,
}

/// A frame of a new number as it reached the display, before it was drawn.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub number: u64,
    pub second: i64,
    /// Its aircraft and its bytes.
    pub size: (usize, usize),
    pub at: Instant,
    pub picture: Arc<Picture>,
}

/// The reference display on the stream at a path, by its own clock, on a thread of its own from one start to
/// the end of the test. Every look and every arrival is kept.
pub struct Watch {
    pub looks: Arc<Mutex<Vec<Look>>>,
    pub arrivals: Arc<Mutex<Vec<Arrival>>>,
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
            let decoded = dif::decode(frame).unwrap().0;
            let arrival = Arrival {
                number,
                second,
                size: (decoded.tracks.len(), frame.len()),
                at,
                picture: Arc::new(Picture::of(&decoded)),
            };
            self.arrivals.lock().unwrap().push(arrival);
        }
    }
}

impl Watch {
    pub fn start(path: &str) -> Self {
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

    pub fn look(&self) -> Look {
        self.looks
            .lock()
            .unwrap()
            .last()
            .copied()
            .unwrap_or_default()
    }

    pub fn wait(&self, what: &str, done: impl Fn(Look) -> bool) {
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
    pub fn switches(&self) -> Vec<(Arrival, Arrival)> {
        let arrivals = self.arrivals.lock().unwrap();
        let pairs = arrivals.windows(2);
        pairs
            .filter(|pair| pair[1].number > pair[0].number + NEW_ENGINE)
            .map(|pair| (pair[0].clone(), pair[1].clone()))
            .collect()
    }

    /// Every frame the display was given of an older cutoff than one it had had: the newest it had had
    /// and the one given.
    pub fn older(&self) -> Vec<(i64, i64)> {
        let mut newest = i64::MIN;
        let mut older = Vec::new();
        for arrival in self.arrivals.lock().unwrap().iter() {
            if arrival.second < newest {
                older.push((newest, arrival.second));
            }
            newest = newest.max(arrival.second);
        }
        older
    }

    /// Whether the silence notice ever stood once the first frame had come.
    pub fn told_silent(&self) -> bool {
        let looks = self.looks.lock().unwrap();
        looks.iter().any(|look| look.taken > 0 && look.notice)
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

/// One switch of a supervised session.
#[derive(Clone, Copy, Debug)]
pub struct Switch {
    pub how: &'static str,
    /// From the last frame of the old engine to the first of the new one: as they reached the display, and
    /// as the engines made them.
    pub shown: Duration,
    pub made_ms: i64,
    /// The cutoffs the display has no frame of; -1 when the last one came again.
    pub unseen: i64,
    /// The receipt second of the new engine's first frame, and when it made it.
    pub first: (i64, i64),
}

/// How an engine is lost.
pub const HOW: [&str; 4] = ["hang", "kill", "order", "abort"];

/// Reads on until engine `standby` has the last cutoff the one before it showed; false when it has not
/// inside `limit`.
pub fn in_step(session: &mut Session, standby: usize, limit: Duration) -> bool {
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

/// Loses engine `live` as `how` says, once `strike_at` returns after a frame of it, and measures the
/// switch at `display`, which has seen `live` switches before. The standby must be in step.
pub fn switch(
    session: &mut Session,
    display: &Watch,
    live: usize,
    how: &'static str,
    strike_at: &mut dyn FnMut(),
) -> Switch {
    let standby = live + 1;
    let mut last = session.frame_of(live);
    strike_at();
    match how {
        "hang" => assert!(signal("-STOP", &session.engines[live])),
        "kill" => assert!(signal("-KILL", &session.engines[live])),
        "abort" => assert!(signal("-ABRT", &session.engines[live])),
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
    let (before, after) = display.switches().swap_remove(live);
    Switch {
        how,
        shown: after.at - before.at,
        made_ms: first.1 - last.1,
        unseen: after.second - before.second - 1,
        first,
    }
}

/// A supervised session of `load` whose engine hangs, whose next is killed and whose third is closed by an
/// order, each `into` a cutoff's second, seen by one display that is started once.
pub fn switch_by_switch(load: &[&str], into: Duration) -> Vec<Switch> {
    let (dir, _) = scratch("switches");
    let path = dir.join("s.sock").to_str().unwrap().to_owned();
    let display = Watch::start(&path);
    let mut session = Session::start(&dir.join("engines"), &["--displays", &path], load, LONG);
    let mut switches = Vec::new();
    for (live, how) in HOW.into_iter().take(3).enumerate() {
        assert!(
            in_step(&mut session, live + 1, Duration::from_secs(120)),
            "no standby for the {how}"
        );
        let done = switch(&mut session, &display, live, how, &mut || sleep(into));
        switches.push(done);
    }
    assert!(!display.told_silent(), "{switches:?}");
    assert_eq!(display.older(), [], "{switches:?}");
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
    switches
}

/// A new folder for a test's session, and the wall second to count its feed from.
pub fn scratch(name: &str) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("oa-switches-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    (dir, now())
}

/// Says the least, the middle and the most of `values`.
pub fn spread(what: &str, mut values: Vec<i64>) {
    values.sort_unstable();
    if let [least, .., most] = values[..] {
        let middle = values[values.len() / 2];
        let of = values.len();
        say!("{what}\tof {of}\tleast {least}\tmiddle {middle}\tmost {most}");
    } else {
        say!("{what}\t{values:?}");
    }
}

/// This wall millisecond.
fn now_ms() -> i64 {
    let now = UNIX_EPOCH.elapsed().unwrap();
    i64::try_from(now.as_millis()).unwrap()
}
