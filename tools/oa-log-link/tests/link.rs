//! The two programs on a session that writes its log as an engine does, with a standby on the copy. The
//! link goes through a relay of the test, which cuts it or holds it at a chosen byte.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_log_link::names::{self, Name};
use oa_log_link::send;
use oa_log_link::wire::{Message, MOST_BODY};
use oa_regional_session::durable_sync::Pacing;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::host_faults::{panic_path, Cover};
use oa_regional_session::input_log::LogInput;
use oa_regional_session::input_log_file::{
    durable_path, evidence_path, set_thread_limits, FileLog,
};
use oa_regional_session::input_log_set::numbered;
use oa_regional_session::log_lock::{copy_path, gone_path, lock_path, successor_path};
use oa_regional_session::log_stop::stop_path;
use oa_regional_session::operator::ENTRY_AUDIT_FILE;
use oa_regional_session::runtime::{regional_adaptation_sha256, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::standby::{ordered_path, stand_by, stand_by_from_state, Own};
use oa_regional_session::weather::store_of;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// No test waits for a time: each waits for what it asks for, and this long at most.
const LIMIT: Duration = Duration::from_secs(120);
const LOG: &str = "live.oalog";

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "waited for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A folder of this process under the temporary directory, removed when it goes out of use.
struct Fresh(PathBuf);

impl Fresh {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-link-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("live")).unwrap();
        Self(dir)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A process that is killed when a test ends, a test that fails included.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(command: &str, folder: &Path, socket: &Path) -> Command {
    let mut program = Command::new(env!("CARGO_BIN_EXE_oa-log-link"));
    program
        .arg(command)
        .arg(folder)
        .arg(socket)
        .stdin(Stdio::null());
    program
}

fn keeper(dir: &Fresh) -> Running {
    let keeper = Running(
        program("keep", &dir.at("copy"), &dir.at("keep.sock"))
            .spawn()
            .unwrap(),
    );
    wait_for("the keeper's socket", || {
        UnixStream::connect(dir.at("keep.sock")).is_ok()
    });
    keeper
}

fn sender(dir: &Fresh, socket: &str) -> Running {
    Running(
        program("send", &dir.at("live"), &dir.at(socket))
            .spawn()
            .unwrap(),
    )
}

/// The sender on a thread of this process, with messages of its own size and pace.
struct Sending {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Sending {
    fn start(dir: &Fresh, socket: &str, chunk: usize, pause: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (folder, socket, theirs) = (dir.at("live"), dir.at(socket), Arc::clone(&stop));
        let options = send::Options { chunk, pause };
        let thread = std::thread::spawn(move || send::send(&folder, &socket, options, &theirs));
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the relay does with the connections to come.
#[derive(Default)]
struct Plan {
    /// For each connection in turn: how many of the sender's bytes go through before the link is cut,
    /// or with `hold` stands still.
    places: std::collections::VecDeque<u64>,
    hold: bool,
    down: bool,
    open: Vec<UnixStream>,
}

/// The link between the two programs: `relay.sock` to `keep.sock`.
#[derive(Clone)]
struct Relay {
    plan: Arc<Mutex<Plan>>,
    /// The places reached.
    reached: Arc<AtomicUsize>,
}

impl Relay {
    fn start(dir: &Fresh, places: Vec<u64>, hold: bool) -> Self {
        let listener = UnixListener::bind(dir.at("relay.sock")).unwrap();
        let relay = Self {
            plan: Arc::new(Mutex::new(Plan {
                places: places.into(),
                hold,
                ..Plan::default()
            })),
            reached: Arc::default(),
        };
        let (theirs, to) = (relay.clone(), dir.at("keep.sock"));
        std::thread::spawn(move || {
            for from in listener.incoming() {
                theirs.carry(from.unwrap(), &to);
            }
        });
        relay
    }

    fn carry(&self, from: UnixStream, to: &Path) {
        let mut plan = self.plan.lock().unwrap();
        if plan.down {
            return;
        }
        let Ok(to) = UnixStream::connect(to) else {
            return;
        };
        let (place, hold) = (plan.places.pop_front(), plan.hold);
        plan.open.push(from.try_clone().unwrap());
        plan.open.push(to.try_clone().unwrap());
        let (mut back_from, mut back_to) = (to.try_clone().unwrap(), from.try_clone().unwrap());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut back_from, &mut back_to);
            let _ = back_to.shutdown(Shutdown::Both);
        });
        let (reached, again) = (Arc::clone(&self.reached), Arc::clone(&self.plan));
        std::thread::spawn(move || {
            let (mut from, mut to) = (from, to);
            let mut left = place.unwrap_or(u64::MAX);
            let mut bytes = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut bytes) {
                let through = n.min(usize::try_from(left).unwrap_or(usize::MAX));
                if to.write_all(&bytes[..through]).is_err() {
                    break;
                }
                left -= through as u64;
                if left == 0 {
                    reached.fetch_add(1, Ordering::SeqCst);
                    if hold {
                        return;
                    }
                    break;
                }
            }
            let _ = from.shutdown(Shutdown::Both);
            let _ = to.shutdown(Shutdown::Both);
            // A connection that ended before its place, one refused among them, leaves it to the next.
            if let Some(place) = place.filter(|_| left > 0) {
                again.lock().unwrap().places.push_front(place);
            }
        });
    }

    /// Ends every connection, one that stands still too.
    fn cut(&self) {
        for stream in self.plan.lock().unwrap().open.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn set_down(&self, down: bool) {
        self.plan.lock().unwrap().down = down;
        if down {
            self.cut();
        }
    }
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap()
}

fn load(aircraft: usize) -> ScaleLoad {
    ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft,
        variant: LoadVariant::Conus,
    })
}

fn put_whole(path: &Path, bytes: &[u8]) {
    let part = path.with_extension("tmp");
    std::fs::write(&part, bytes).unwrap();
    std::fs::rename(part, path).unwrap();
}

/// A live session whose log is `live/live.oalog`, with an audit chain and weather files beside it,
/// which the test writes as a session does.
struct Live {
    load: ScaleLoad,
    runtime: RegionalRuntime,
    log: FileLog,
    path: PathBuf,
    chain: std::fs::File,
    second: u32,
    weather: u32,
    /// A file of the log takes few records.
    small: bool,
}

impl Live {
    /// With `records`, a file of the log takes that many and the log goes on at half.
    fn new(dir: &Fresh, aircraft: usize, records: Option<u64>) -> Self {
        let mut runtime = runtime();
        let path = dir.at("live").join(LOG);
        set_thread_limits(records.map(|records| (records, 1 << 32)));
        let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
        set_thread_limits(None);
        log.set_pacing(Pacing::Unpaced);
        if records.is_some() {
            log.go_on_in_new_files();
        }
        oa_regional_session::input_log_audit::start(&mut log, &mut runtime).unwrap();
        let chain = std::fs::File::create(dir.at("live").join(ENTRY_AUDIT_FILE)).unwrap();
        Self {
            load: load(aircraft),
            runtime,
            log,
            path,
            chain,
            second: 0,
            weather: 0,
            small: records.is_some(),
        }
    }

    fn step(&mut self) {
        self.second += 1;
        let second = self.second;
        writeln!(self.chain, "row of the chain before cutoff {second}").unwrap();
        let stamp = Stamp {
            wall_ms: i64::from(second) * 1000,
            monotonic_ns: u64::from(second) * 1_000_000_000,
        };
        let batch = self.load.batch(second).unwrap();
        let input = LogInput::Step { batch, stamp };
        assert!(self.log.apply(&mut self.runtime, &input).frame.is_some());
        // A small file is full before a slow disk has the next one made, unless the disk keeps up.
        wait_for("the disk", || {
            let (records, on_disk) = self.log.records_on_disk();
            !self.small || records.saturating_sub(on_disk) < 4
        });
    }

    /// A new weather file in the store beside the log, under the digest of its bytes.
    fn weather(&mut self) {
        self.weather += 1;
        let bytes: Vec<u8> = (0..700u32).map(|n| (n * 31 + self.weather) as u8).collect();
        let store = store_of(&self.path);
        std::fs::create_dir_all(&store).unwrap();
        put_whole(
            &store.join(oa_sha256::to_hex(&oa_sha256::sha256(&bytes))),
            &bytes,
        );
    }

    /// Steps once if the copy is close behind, so that the link always has something to carry.
    fn keep_feeding(&mut self, copy: &Path, most: u32) {
        let behind = total(&self.path).saturating_sub(total(&copy.join(LOG)));
        if behind < 8_192 && self.second < most {
            self.step();
            if self.second % 3 == 0 {
                self.weather();
            }
        }
    }

    fn close(self) -> u32 {
        assert_eq!(self.log.finish().stop, None);
        self.second
    }
}

fn length(path: &Path) -> u64 {
    oa_sealed::open_regular(path).map_or(0, |(_, bytes)| bytes)
}

/// The bytes of every file of the log at `log`.
fn total(log: &Path) -> u64 {
    (0..)
        .map(|n| numbered(log, n))
        .take_while(|file| file.exists())
        .map(|file| length(&file))
        .sum()
}

fn names_of(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    found.sort();
    found
}

/// The files of a folder that are sent, by where they are from it, with their bytes.
fn sent_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let store = format!("{LOG}{}", names::WEATHER);
    let mut files: Vec<PathBuf> = names_of(dir)
        .into_iter()
        .filter(|name| Name::of(LOG, name).is_some())
        .map(PathBuf::from)
        .collect();
    let weather = names_of(&dir.join(&store)).into_iter();
    files.extend(weather.map(|name| Path::new(&store).join(name)));
    files
        .into_iter()
        .map(|file| {
            let bytes = std::fs::read(dir.join(&file)).unwrap_or_default();
            (file, bytes)
        })
        .collect()
}

/// Waits until the copy holds every file of the live folder, byte for byte, and nothing more that is
/// sent or half made.
fn same(dir: &Fresh) {
    let live = sent_files(&dir.at("live"));
    let start = Instant::now();
    loop {
        let copy = sent_files(&dir.at("copy"));
        if copy == live {
            return;
        }
        let lengths = |files: &[(PathBuf, Vec<u8>)]| {
            let of =
                |(file, bytes): &(PathBuf, Vec<u8>)| format!("{} {}", file.display(), bytes.len());
            files.iter().map(of).collect::<Vec<_>>()
        };
        assert!(
            start.elapsed() < LIMIT,
            "live {:?}\ncopy {:?}",
            lengths(&live),
            lengths(&copy)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Derivation: the list in `names` is the one thing that says what is sent, so each name of the
// session's own has to be on it, under one spelling and as no path, and the lock and the marks have to
// be where the session looks for them.
// REQ: OA-REG-151
#[test]
fn the_names_sent_are_the_session_s_own() {
    let log = Path::new(LOG);
    let of = |path: PathBuf| Name::of(LOG, path.to_str().unwrap());
    assert_eq!(of(numbered(log, 0)), Some(Name::Log(0)));
    assert_eq!(of(numbered(log, 12)), Some(Name::Log(12)));
    assert_eq!(of(evidence_path(log)), Some(Name::Evidence(0)));
    assert_eq!(
        of(evidence_path(&numbered(log, 2))),
        Some(Name::Evidence(2))
    );
    assert_eq!(of(durable_path(log)), Some(Name::Mark(".durable")));
    assert_eq!(of(ordered_path(log)), Some(Name::Mark(".ordered")));
    assert_eq!(of(stop_path(log)), Some(Name::Mark(".stopped")));
    assert_eq!(of(successor_path(log)), Some(Name::Mark(names::SUCCESSOR)));
    assert_eq!(of(panic_path(log)), Some(Name::Mark(".panic")));
    assert_eq!(Name::of(LOG, ENTRY_AUDIT_FILE), Some(Name::Chain));
    // Where a standby looks for the other chain.
    assert_eq!(Name::of(LOG, "quarantine.audit"), Some(Name::Quarantine));
    assert_eq!(
        lock_path(log),
        PathBuf::from(format!("{LOG}{}", names::LOCK))
    );
    assert_eq!(
        store_of(log),
        PathBuf::from(format!("{LOG}{}", names::WEATHER))
    );
    assert_eq!(
        copy_path(log),
        PathBuf::from(format!("{LOG}{}", names::COPY))
    );
    assert_eq!(
        gone_path(log),
        PathBuf::from(format!("{LOG}{}", names::GONE))
    );
    assert_eq!(
        Name::of(LOG, "live.oalog.000002.state"),
        Some(Name::State(2))
    );
    assert_eq!(Name::of(LOG, "live.oalog.before"), Some(Name::Before));
    // A state inside a file is of no kind that is sent: it is removed while the session goes on.
    for inside in [
        "live.oalog.at000000000123.state",
        "live.oalog.000002.at000000000123.state",
    ] {
        assert_eq!(Name::of(LOG, inside), None, "{inside}");
        assert!(names::is_between(LOG, inside), "{inside}");
    }
    assert!(!names::is_between(LOG, "live.oalog.000002.state"));
    let no_first = "live.oalog.state";
    for other in [
        "",
        "live.oalog.1",
        "live.oalog.000000",
        "live.oalog.gone",
        no_first,
    ] {
        assert_eq!(Name::of(LOG, other), None, "{other}");
    }
    for other in ["a/b.oalog", "..oalog", "a b.oalog", "a.log"] {
        assert!(!names::is_log(other), "{other}");
    }
}

// Derivation: a file of the log takes 16 records and the log goes on at half, so 20 cutoffs make three
// files, each with its evidence. With the chain, two weather files and more as they come, a panic file
// and the mark of the close, the copy made while the session writes holds each of them, and the keeper's
// two numbers reach the bytes of the log.
// REQ: OA-REG-151
#[test]
fn a_session_sent_while_it_is_written_is_the_same_on_the_other_side() {
    let dir = Fresh::new("whole");
    let mut live = Live::new(&dir, 30, Some(16));
    live.weather();
    live.step();
    // The other audit chain, of a session with a release from quarantine.
    std::fs::write(dir.at("live").join("quarantine.audit"), b"rows").unwrap();
    let _keeper = keeper(&dir);
    let _sender = sender(&dir, "keep.sock");
    for second in 2..=20 {
        live.step();
        if second % 7 == 0 {
            live.weather();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    put_whole(&panic_path(&live.path), b"panic in thread x\n");
    let path = live.path.clone();
    // What the session waits for the copy to have is counted as the keeper counts it (OA-REG-157).
    let end = live.log.position();
    live.close();
    assert!(numbered(&path, 2).exists(), "three files");
    assert_eq!(end, total(&path));
    same(&dir);
    assert!(dir.at("copy").join("quarantine.audit").exists());
    assert_eq!(
        names_of(&dir.at("live").join(format!("{LOG}.weather"))).len(),
        3
    );
    let all = total(&path);
    let pair = [all.to_le_bytes(), all.to_le_bytes()].concat();
    wait_for("the pair file", || {
        std::fs::read(dir.at("keep.sock.pair")).is_ok_and(|held| held == pair)
    });
    let mut asking = UnixStream::connect(dir.at("keep.sock.answers")).unwrap();
    asking.set_read_timeout(Some(LIMIT)).unwrap();
    asking.write_all(b"?").unwrap();
    let mut said = [0; 16];
    asking.read_exact(&mut said).unwrap();
    assert_eq!(said.to_vec(), pair);
}

// Derivation: the link is cut after a number of the sender's bytes that runs from 1 to 3,000 over 200
// connections, so inside a hello, a header of a message, a record and, with messages of 512 bytes, a
// weather file of 700. The session goes on writing. A byte sent twice or lost leaves a file that differs.
// REQ: OA-REG-151
#[test]
fn a_link_cut_at_two_hundred_places_leaves_the_same_copy() {
    let dir = Fresh::new("cuts");
    let mut live = Live::new(&dir, 100, Some(32));
    live.weather();
    live.step();
    let _keeper = keeper(&dir);
    let places = (0..200u64).map(|i| 1 + i * 7_919 % 3_000).collect();
    let relay = Relay::start(&dir, places, false);
    let _sender = Sending::start(&dir, "relay.sock", 512, Duration::ZERO);
    let copy = dir.at("copy");
    wait_for("200 cuts", || {
        live.keep_feeding(&copy, 200);
        relay.reached.load(Ordering::SeqCst) == 200
    });
    live.close();
    same(&dir);
    let parts = |dir: &Path| names_of(dir).into_iter().filter(|n| n.ends_with(".part"));
    assert_eq!(parts(&copy).count(), 0);
    assert_eq!(parts(&copy.join(format!("{LOG}.weather"))).count(), 0);
}

// Derivation: the link stands still at 20 places, and there the sender or, at every other place, the
// keeper is killed and started again. Each goes on from what the copy holds.
// REQ: OA-REG-151
#[test]
fn either_program_killed_at_twenty_places_goes_on_from_the_copy() {
    let dir = Fresh::new("kills");
    let mut live = Live::new(&dir, 100, Some(32));
    live.weather();
    live.step();
    let mut keeping = keeper(&dir);
    let places = (0..20u64).map(|i| 1 + i * 7_919 % 60_000).collect();
    let relay = Relay::start(&dir, places, true);
    let mut sending = sender(&dir, "relay.sock");
    let copy = dir.at("copy");
    for place in 1..=20 {
        wait_for("the place", || {
            live.keep_feeding(&copy, 400);
            relay.reached.load(Ordering::SeqCst) == place
        });
        if place % 2 == 0 {
            drop(keeping);
            relay.cut();
            keeping = keeper(&dir);
        } else {
            drop(sending);
            relay.cut();
            sending = sender(&dir, "relay.sock");
        }
    }
    live.close();
    same(&dir);
    drop((keeping, sending));
}

/// What the sender says as it ends with status 1.
fn refused_sender(dir: &Fresh) -> String {
    let mut sending = program("send", &dir.at("live"), &dir.at("keep.sock"));
    let mut sending = Running(sending.stderr(Stdio::piped()).spawn().unwrap());
    let mut ended = None;
    wait_for("the sender to end", || {
        ended = sending.0.try_wait().unwrap();
        ended.is_some()
    });
    assert!(!ended.unwrap().success());
    let mut said = String::new();
    let mut out = sending.0.stderr.take().unwrap();
    out.read_to_string(&mut said).unwrap();
    said
}

// Derivation: the copy of a session that goes on is made; then its last byte is another. A sender that
// looked only at the length would add nothing and say nothing, and one that did not look would mix two
// sessions. Then the copy is marked whole: a keeper started on it takes nothing more.
// REQ: OA-REG-151
#[test]
fn a_copy_that_differs_or_is_whole_is_refused_by_name_and_not_touched() {
    let dir = Fresh::new("other");
    let mut live = Live::new(&dir, 30, None);
    live.log.sync_beside_step();
    (1..=5).for_each(|_| live.step());
    {
        let (_keeper, _sender) = (keeper(&dir), sender(&dir, "keep.sock"));
        same(&dir);
    }
    let log = dir.at("copy").join(LOG);
    let mut bytes = std::fs::read(&log).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&log, bytes).unwrap();
    let held = || (names_of(&dir.at("copy")), sent_files(&dir.at("copy")));
    for (whole, why) in [
        (false, "live.oalog: the copy is not of this file"),
        (true, "the copy is whole"),
    ] {
        if whole {
            std::fs::write(gone_path(&log), b"").unwrap();
        }
        let before = held();
        let _keeper = keeper(&dir);
        let said = refused_sender(&dir);
        assert!(said.contains(why), "{said}");
        assert_eq!(held(), before);
    }
}

// Derivation: the folder of a live log is copied byte for byte into another, which is what a log of another
// life looks like at its most alike: same name, same bytes. Its sender is refused, the copy is as it was,
// and the keeper ends, so that whoever runs it gives the next one a new folder. A sender of the first
// folder is taken again.
// REQ: OA-REG-151
#[test]
fn the_log_of_another_life_is_refused_however_alike_and_the_keeper_ends() {
    let dir = Fresh::new("lives");
    let mut live = Live::new(&dir, 30, None);
    live.log.sync_beside_step();
    (1..=5).for_each(|_| live.step());
    let mut keeping = keeper(&dir);
    {
        let _sender = sender(&dir, "keep.sock");
        same(&dir);
    }
    let other = Fresh::new("lives-again");
    std::fs::create_dir_all(other.at("live")).unwrap();
    for (path, bytes) in sent_files(&dir.at("live")) {
        let to = other.at("live").join(path);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, bytes).unwrap();
    }
    let held = || (names_of(&dir.at("copy")), sent_files(&dir.at("copy")));
    let before = held();
    {
        let _sender = sender(&dir, "keep.sock");
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            keeping.0.try_wait().unwrap().is_none(),
            "the same life again"
        );
    }
    let mut second = program("send", &other.at("live"), &dir.at("keep.sock"));
    let mut second = Running(second.stderr(Stdio::piped()).spawn().unwrap());
    wait_for("the keeper to end", || {
        keeping.0.try_wait().unwrap().is_some()
    });
    let mut said = [0; 512];
    let read = second.0.stderr.take().unwrap().read(&mut said).unwrap();
    let said = String::from_utf8_lossy(&said[..read]);
    assert!(said.contains("another life of this log"), "{said}");
    assert_eq!(held(), before);
}

// Derivation: the sockets of a keeper and of a sender are removed, as a supervisor does that goes on
// without them. Both end, and another pair listens at the same names.
// REQ: OA-REG-151
#[test]
fn a_keeper_and_a_sender_whose_socket_is_taken_from_them_end() {
    let dir = Fresh::new("left");
    let mut live = Live::new(&dir, 30, None);
    live.log.sync_beside_step();
    live.step();
    let (mut keeping, mut sending) = (keeper(&dir), sender(&dir, "keep.sock"));
    same(&dir);
    for socket in ["keep.sock", "keep.sock.answers"] {
        std::fs::remove_file(dir.at(socket)).unwrap();
    }
    wait_for("both to end", || {
        let ended = |running: &mut Running| running.0.try_wait().unwrap().is_some();
        ended(&mut keeping) && ended(&mut sending)
    });
    let (_keeper, _sender) = (keeper(&dir), sender(&dir, "keep.sock"));
    live.step();
    same(&dir);
}

// Derivation: a sender says hello and sends a chain, as one does before any file of the log, and dies. The
// sender of another life is refused and the keeper ends, as for a log.
// REQ: OA-REG-151
#[test]
fn a_copy_that_has_only_a_chain_is_of_one_life_already() {
    let dir = Fresh::new("chain");
    let mut keeping = keeper(&dir);
    let mut first = greeted(&dir);
    let chain = Message::Data {
        name: "entry-audit.log".into(),
        offset: 0,
        bytes: b"a chain".to_vec(),
    };
    chain.send(&mut first).unwrap();
    wait_for("the chain", || {
        dir.at("copy").join("entry-audit.log").exists()
    });
    drop(first);
    // A keeper that still has the connection before closes a new one, so the other is heard when it has not.
    wait_for("the keeper to end", || {
        if let Ok(mut other) = UnixStream::connect(dir.at("keep.sock")) {
            other.set_read_timeout(Some(LIMIT)).unwrap();
            let _ = Message::Hello(LOG.into(), [2; 16]).send(&mut other);
            let _ = Message::read(&mut other);
        }
        keeping.0.try_wait().unwrap().is_some()
    });
}

/// A connection to the keeper that has said hello and has all it has to say.
fn greeted(dir: &Fresh) -> UnixStream {
    let mut greeted = None;
    wait_for("the keeper to take a sender", || {
        let mut stream = UnixStream::connect(dir.at("keep.sock")).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        // A keeper that still has the connection before closes this one.
        let _ = Message::Hello(LOG.into(), [1; 16]).send(&mut stream);
        loop {
            match Message::read(&mut stream) {
                Ok(Message::Have { .. }) => {}
                Ok(Message::Ready) => break greeted = Some(stream),
                _ => break,
            }
        }
        greeted.is_some()
    });
    greeted.unwrap()
}

fn refusal(stream: &mut UnixStream) -> String {
    loop {
        match Message::read(stream).unwrap() {
            Message::Refused { why, .. } => return why,
            Message::Pair { .. } => {}
            other => panic!("{other:?}"),
        }
    }
}

// REQ: OA-REG-151
#[test]
fn a_peer_that_says_what_it_may_not_is_refused_and_the_keeper_goes_on() {
    let dir = Fresh::new("peer");
    let _keeper = keeper(&dir);
    for wire in [
        "../live.oalog",
        "live.oalog/x",
        "manifest.tsv",
        "live.oalog.lock",
    ] {
        let mut peer = greeted(&dir);
        let data = Message::Data {
            name: wire.into(),
            offset: 0,
            bytes: vec![1],
        };
        data.send(&mut peer).unwrap();
        assert!(
            refusal(&mut peer).contains("is not a file that is sent"),
            "{wire}"
        );
    }
    let mut peer = greeted(&dir);
    let long = u32::try_from(MOST_BODY + 1).unwrap().to_le_bytes();
    peer.write_all(&[&[4][..], &long].concat()).unwrap();
    assert!(refusal(&mut peer).contains("a message of"));
    // A second sender while one is connected.
    let first = greeted(&dir);
    let mut second = UnixStream::connect(dir.at("keep.sock")).unwrap();
    second.set_read_timeout(Some(LIMIT)).unwrap();
    assert!(refusal(&mut second).contains("connected already"));
    drop(first);
    let marks = [".copy", ".life", ".lock"].map(|end| format!("{LOG}{end}"));
    assert_eq!(names_of(&dir.at("copy")), marks);
    let mut live = Live::new(&dir, 30, None);
    (1..=3).for_each(|_| live.step());
    live.close();
    // A keeper given the live folder for its copy would keep that log's standby from it.
    let mut wrong = program("keep", &dir.at("live"), &dir.at("wrong.sock"));
    assert!(!wrong.status().unwrap().success());
    assert!(!copy_path(&dir.at("live").join(LOG)).exists());
    let _sender = sender(&dir, "keep.sock");
    same(&dir);
}

// Derivation: the session is closed before the sender starts, so it finds every file and mark at once, and
// it waits after each message. At every look: the mark of the close is there only with every byte of
// every file before it; a file of the log is there once the one before it is whole, since the record that
// says the log goes on is the last of that one; the next holds no record before then; and no byte of the
// log is there before the chain and the weather files. The mark that the copy is whole, which the sender's
// word that the engine is gone brings, is there only with all of it.
// REQ: OA-REG-151
#[test]
fn nothing_appears_in_the_copy_before_what_it_stands_on() {
    let dir = Fresh::new("order");
    let mut live = Live::new(&dir, 30, Some(16));
    live.weather();
    (1..=20).for_each(|_| live.step());
    let path = live.path.clone();
    live.close();
    let _keeper = keeper(&dir);
    let _sender = Sending::start(&dir, "keep.sock", 512, Duration::from_millis(3));
    let copy = dir.at("copy").join(LOG);
    let chain = |dir: PathBuf| length(&dir.join(ENTRY_AUDIT_FILE));
    let whole: Vec<u64> = (0..)
        .map(|n| numbered(&path, n))
        .take_while(|f| f.exists())
        .map(|f| length(&f))
        .collect();
    assert!(whole.len() >= 3);
    let mut looks_between = 0;
    wait_for("the whole copy", || {
        let gone = gone_path(&copy).exists();
        if gone {
            assert!(
                durable_path(&copy).exists(),
                "whole before the mark of the close"
            );
        }
        if durable_path(&copy).exists() {
            assert_eq!(total(&copy), total(&path), "the mark before the log");
            assert_eq!(length(&evidence_path(&copy)), length(&evidence_path(&path)));
        }
        for (n, pair) in whole.windows(2).enumerate() {
            let number = u32::try_from(n).unwrap();
            let next = length(&numbered(&copy, number + 1));
            if length(&numbered(&copy, number)) == pair[0] {
                assert!(
                    numbered(&copy, number + 1).exists(),
                    "file {number} whole and no next"
                );
            } else {
                assert!(
                    next <= names::HEADER_BYTES,
                    "records of file {} early",
                    number + 1
                );
            }
        }
        if length(&copy) > 0 {
            assert_eq!(chain(dir.at("copy")), chain(dir.at("live")));
            assert_eq!(names_of(&store_of(&copy)), names_of(&store_of(&path)));
            looks_between += u32::from(total(&copy) < total(&path));
        }
        gone
    });
    assert!(looks_between > 10, "the copy was looked at on its way");
    same(&dir);
}

/// The engine of the takeover: the child's whole life. It makes cutoffs up to the number its input gives,
/// says so, and waits for the next.
#[test]
fn engine_child() {
    let Some(dir) = std::env::var_os("OA_LINK_ENGINE").map(PathBuf::from) else {
        return;
    };
    // The folder is the parent's: nothing here removes it.
    let dir = std::mem::ManuallyDrop::new(Fresh(dir));
    let mut live = Live::new(&dir, 30, None);
    // What a cutoff logged is in the file when the step returns, so that a kill loses none of it.
    live.log.sync_beside_step();
    for line in std::io::stdin().lock().lines() {
        let to: u32 = line.unwrap().parse().unwrap();
        while live.second < to {
            live.step();
        }
        let mut out = std::io::stdout();
        writeln!(out, "at\t{to}").unwrap();
        out.flush().unwrap();
    }
}

struct Engine {
    child: Running,
    out: BufReader<std::process::ChildStdout>,
}

impl Engine {
    fn start(dir: &Fresh) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "engine_child", "--nocapture", "--test-threads=1"])
            .env("OA_LINK_ENGINE", &dir.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = Running(command.spawn().unwrap());
        let out = BufReader::new(child.0.stdout.take().unwrap());
        Self { child, out }
    }

    fn go_to(&mut self, cutoff: u32) {
        writeln!(self.child.0.stdin.as_mut().unwrap(), "{cutoff}").unwrap();
        let mut line = String::new();
        // The test harness of the child writes lines of its own.
        while !line.ends_with(&format!("at\t{cutoff}\n")) {
            line.clear();
            assert_ne!(
                self.out.read_line(&mut line).unwrap(),
                0,
                "the engine ended"
            );
        }
    }
}

// Derivation: the standby on the copy has applied cutoff 5 when the link is cut. The engine goes on to 12
// and then, for ten seconds, nothing comes: a lock let go on silence would have this standby take over
// here. Then the keeper is killed, which frees the copy's lock, and for ten seconds more: a standby that
// took a free lock for an engine that is gone would take over here. The engine is killed, still unheard,
// and the keeper started again. When the link is back the sender sends the rest and says that the engine
// is gone, and the standby goes on from cutoff 12, with 13 to 17 from its own feed. The
// session it then serves ends at the cutoff after its fifth frame, which is 18.
// REQ: OA-REG-151
#[test]
fn a_standby_waits_through_a_cut_link_and_a_dead_keeper_and_takes_over_from_a_dead_engine() {
    let dir = Fresh::new("takeover");
    let mut engine = Engine::start(&dir);
    engine.go_to(5);
    let keeping = keeper(&dir);
    let relay = Relay::start(&dir, Vec::new(), false);
    let _sender = sender(&dir, "relay.sock");
    same(&dir);
    let (heard, feed) = std::sync::mpsc::channel();
    let fed = load(30);
    let at = Arc::new(AtomicI64::new(0));
    let (log, own_dir, theirs) = (dir.at("copy").join(LOG), dir.at("standby"), Arc::clone(&at));
    let last = fed.batch(18).unwrap().receipt_ns;
    let last_shown = Arc::new(AtomicBool::new(false));
    let closed = Arc::clone(&last_shown);
    let standby = std::thread::spawn(move || {
        let own = Own {
            feed,
            at: &mut |applied| theirs.store(applied.unwrap_or(0), Ordering::Release),
            ordered: &AtomicBool::new(false),
            closed: &closed,
            taken: &mut || (),
            shown: &mut |_, applied| {
                // The cutoffs before the newest held are stepped and not shown (OA-REG-139).
                let frame = applied.frame.as_ref().unwrap();
                closed.store(frame.surveillance.time_ns == last, Ordering::Release);
            },
            old_chain: None,
            cover: &|| Some(Cover::FULL),
            seat: None,
        };
        stand_by(runtime(), &log, &own_dir, Some(own))
    });
    let fifth = fed.batch(5).unwrap().receipt_ns;
    wait_for("the standby in step", || {
        // A batch it has had from the log already makes it say where it is.
        let _ = heard.send(fed.batch(1).unwrap());
        std::thread::sleep(Duration::from_millis(20));
        at.load(Ordering::Acquire) == fifth
    });
    relay.set_down(true);
    engine.go_to(12);
    std::thread::sleep(Duration::from_secs(10));
    let successor = successor_path(&dir.at("copy").join(LOG));
    let following = || !standby.is_finished() && !successor.exists();
    assert!(following(), "after the cut");
    drop(keeping);
    std::thread::sleep(Duration::from_secs(10));
    assert!(following(), "after the keeper's death");
    drop(engine);
    let _keeping = keeper(&dir);
    std::thread::sleep(Duration::from_secs(1));
    assert!(following(), "after the engine's death, unheard");
    for second in 6..=18 {
        heard.send(fed.batch(second).unwrap()).unwrap();
    }
    relay.set_down(false);
    wait_for("the last cutoff's frame", || {
        last_shown.load(Ordering::Acquire)
    });
    // The standby waits for the cutoff after it, until its feed ends.
    drop(heard);
    wait_for("the takeover", || standby.is_finished());
    let followed = standby.join().unwrap().unwrap();
    assert!(
        followed.engine_gone && !followed.feed_lost,
        "{}",
        followed.text()
    );
    assert_eq!((followed.cutoffs, followed.took_over), (12, Some(6)));
}

/// The age of each byte of the log when it came to the copy: from the looks at both, at which a length
/// was first seen. What was there at the first look has none.
fn ages(live: &[(Instant, u64)], copy: &[(Instant, u64)]) -> Vec<(Duration, u64)> {
    let mut ages = Vec::new();
    let (mut from, mut copied) = (live.first().map_or(0, |&(_, to)| to), copy.iter());
    let mut here = copied.next();
    for &(written, to) in live {
        while from < to {
            let Some(&(came, held)) = here else {
                return ages;
            };
            if held <= from {
                here = copied.next();
                continue;
            }
            let upto = held.min(to);
            ages.push((came.saturating_duration_since(written), upto - from));
            from = upto;
        }
    }
    ages
}

// A measurement and no rule: at 10,000 aircraft, a cutoff a second for 20 seconds, how old each byte of
// the log is when it is in the copy. The looks at both lengths are some 200 microseconds apart. Written to
// the standard error itself, which the harness does not hold back.
// REQ: OA-REG-151
#[test]
fn how_far_the_copy_is_behind_at_ten_thousand_aircraft() {
    let dir = Fresh::new("behind");
    let mut live = Live::new(&dir, 10_000, None);
    live.step();
    let _keeper = keeper(&dir);
    let _sender = sender(&dir, "keep.sock");
    same(&dir);
    let done = Arc::new(AtomicBool::new(false));
    let logs = [live.path.clone(), dir.at("copy").join(LOG)];
    let looked = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut seen: [Vec<(Instant, u64)>; 2] = Default::default();
            while !done.load(Ordering::Acquire) {
                for (log, seen) in logs.iter().zip(&mut seen) {
                    let held = length(log);
                    if seen.last().is_none_or(|&(_, last)| last < held) {
                        seen.push((Instant::now(), held));
                    }
                }
                std::thread::sleep(Duration::from_micros(100));
            }
            seen
        })
    };
    let start = Instant::now();
    for second in 1..=20 {
        std::thread::sleep((Duration::from_secs(1) * second).saturating_sub(start.elapsed()));
        live.step();
    }
    let path = live.path.clone();
    live.close();
    same(&dir);
    std::thread::sleep(Duration::from_millis(100));
    done.store(true, Ordering::Release);
    let [written, came] = looked.join().unwrap();
    let mut ages = ages(&written, &came);
    ages.sort_unstable();
    let all: u64 = ages.iter().map(|(_, bytes)| bytes).sum();
    assert_eq!(all, total(&path) - written[0].1);
    let at = |per_mille: u64| {
        let mut below = 0;
        let reached = ages.iter().find(|(_, bytes)| {
            below += bytes;
            below * 1000 >= all * per_mille
        });
        reached.unwrap().0.as_secs_f64() * 1e3
    };
    // Written past the harness, which keeps what a passing test prints.
    let mut past = std::io::stderr();
    writeln!(
        past,
        "LINK BEHIND at 10,000 aircraft, {all} bytes of log: middle {:.2} ms, 99 % {:.2} ms, most {:.2} ms",
        at(500),
        at(990),
        at(1000)
    )
    .unwrap();
}

/// A relay of whole messages, `relay.sock` to `keep.sock`, that counts the sender's asks.
fn counting_asks(dir: &Fresh) -> Arc<AtomicUsize> {
    let listener = UnixListener::bind(dir.at("relay.sock")).unwrap();
    let (to, asks) = (dir.at("keep.sock"), Arc::new(AtomicUsize::new(0)));
    let theirs = Arc::clone(&asks);
    std::thread::spawn(move || {
        for from in listener.incoming() {
            let mut from = from.unwrap();
            let mut keeper = UnixStream::connect(&to).unwrap();
            let (mut back_from, mut back_to) =
                (keeper.try_clone().unwrap(), from.try_clone().unwrap());
            std::thread::spawn(move || std::io::copy(&mut back_from, &mut back_to));
            while let Ok(message) = Message::read(&mut from) {
                if message == Message::Ask {
                    theirs.fetch_add(1, Ordering::SeqCst);
                }
                if message.send(&mut keeper).is_err() {
                    break;
                }
            }
        }
    });
    asks
}

// Derivation: the log gets ten cutoffs, each waited for in the copy. A sender that asked once a second
// would take over 9 s to ask ten times; one that asks after what it sends, while somebody listens, has
// asked ten times as soon as the tenth has gone.
// REQ: OA-REG-151
#[test]
fn with_somebody_listening_the_sender_asks_after_the_bytes_it_sends() {
    let dir = Fresh::new("asks");
    let mut live = Live::new(&dir, 30, None);
    live.log.sync_beside_step();
    live.step();
    let _keeper = keeper(&dir);
    let asks = counting_asks(&dir);
    let _sender = sender(&dir, "relay.sock");
    same(&dir);
    let mut listening = UnixStream::connect(dir.at("relay.sock.answers")).unwrap();
    listening.set_read_timeout(Some(LIMIT)).unwrap();
    // It is heard from the next round on.
    listening.read_exact(&mut [0; 16]).unwrap();
    let (before, start) = (asks.load(Ordering::SeqCst), Instant::now());
    let copy = dir.at("copy").join(LOG);
    for _ in 0..10 {
        live.step();
        wait_for("the copy", || total(&copy) == total(&live.path));
    }
    wait_for("ten asks", || asks.load(Ordering::SeqCst) >= before + 10);
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "{:?}",
        start.elapsed()
    );
}

/// The name of the log a standby writes.
const OWN: &str = "session.oalog";

fn state_of(folder: &Path, number: u32) -> PathBuf {
    let mut name = numbered(&folder.join(OWN), number).into_os_string();
    name.push(".state");
    PathBuf::from(name)
}

/// A session of four files, as a standby that followed it wrote it in `dir/own`, with the state each
/// later file begins with. The engine that wrote it is gone.
fn with_states(dir: &Fresh) -> PathBuf {
    let mut live = Live::new(dir, 30, Some(16));
    let (log, own) = (live.path.clone(), dir.at("own"));
    let theirs = own.clone();
    let following = std::thread::spawn(move || stand_by(runtime(), &log, &theirs, None));
    let mut number = 1;
    while number < 4 {
        live.step();
        while number < 4 && numbered(&live.path, number).exists() {
            wait_for("its state", || state_of(&own, number).exists());
            number += 1;
        }
    }
    live.close();
    following.join().unwrap().unwrap();
    own
}

/// What a standby that begins from a state makes of the log in `folder`: the file it began at, the
/// state at its last cutoff.
fn read_from_a_state(folder: &Path, own: &Path) -> (u32, [u8; 32]) {
    let fresh = || Ok(runtime());
    let log = folder.join(OWN);
    let followed = stand_by_from_state(runtime(), &fresh, &log, own, None, None).unwrap();
    let from = followed.from.expect("it began from a state").0;
    (from, followed.last_state.unwrap())
}

/// The bytes of the files from `first` on of the log in `folder`.
fn total_from(folder: &Path, first: u32) -> u64 {
    (first..)
        .map(|n| numbered(&folder.join(OWN), n))
        .take_while(|file| file.exists())
        .map(|file| length(&file))
        .sum()
}

/// The lock of the log in `folder`, held as an engine that runs holds it.
fn held(folder: &Path) -> std::fs::File {
    let file = std::fs::File::create(lock_path(&folder.join(OWN))).unwrap();
    file.lock().unwrap();
    file
}

fn send_from(folder: &Path, dir: &Fresh, socket: &str, chunk: usize) -> Sending {
    let stop = Arc::new(AtomicBool::new(false));
    let (folder, socket, theirs) = (folder.to_owned(), dir.at(socket), Arc::clone(&stop));
    let pause = Duration::ZERO;
    let options = send::Options { chunk, pause };
    let thread = std::thread::spawn(move || send::send(&folder, &socket, options, &theirs));
    Sending {
        stop,
        thread: Some(thread),
    }
}

/// Waits until the sender on `socket` has said that the keeper has `bytes` of the log, on its disk.
fn counted(dir: &Fresh, socket: &str, bytes: u64) {
    let pair = [bytes.to_le_bytes(), bytes.to_le_bytes()].concat();
    let file = dir.at(&format!("{socket}.pair"));
    wait_for("the count", || {
        std::fs::read(&file).is_ok_and(|held| held == pair)
    });
}

// Derivation: the newest state left is that of file 2 of 0 to 3, so the copy begins there, and the
// keeper counts the bytes of files 0 and 1 as had: its number is the place the session is at, which is
// the length of all four. A keeper that did not keep it with its mark would count two files less after it
// is started again.
// REQ: OA-REG-151
#[test]
fn a_copy_begun_at_file_two_of_four_counts_as_the_session_does() {
    let dir = Fresh::new("count");
    let own = with_states(&dir);
    std::fs::remove_file(state_of(&own, 3)).unwrap();
    let _engine = held(&own);
    let keeping = keeper(&dir);
    let sending = send_from(&own, &dir, "keep.sock", 512);
    let all = total_from(&own, 0);
    counted(&dir, "keep.sock", all);
    let copy = dir.at("copy");
    assert!(!copy.join(OWN).exists() && !numbered(&copy.join(OWN), 1).exists());
    assert!(numbered(&copy.join(OWN), 2).exists() && state_of(&copy, 2).exists());
    drop((sending, keeping));
    let _keeping = keeper(&dir);
    let _sending = send_from(&own, &dir, "keep.sock", 512);
    counted(&dir, "keep.sock", all);
}

// Derivation: a standby that began at file 1 wrote files 1 to 3 and lists file 0. Its copy begins at the
// state of file 2, so its list names files 0 and 1 where they are, and it counts its own file 1: the
// standby on the copy begins at file 2 and comes to the state a standby of the session does.
// REQ: OA-REG-151, OA-REG-156
#[test]
fn a_log_begun_from_a_state_has_a_copy_that_a_standby_reads() {
    let dir = Fresh::new("later");
    let own = with_states(&dir);
    for number in [2, 3] {
        std::fs::rename(state_of(&own, number), dir.at(&format!("{number}.state"))).unwrap();
    }
    let written = dir.at("written");
    let (from, end) = read_from_a_state(&own, &written);
    assert_eq!(from, 1);
    assert!(!written.join(OWN).exists(), "it wrote no first file");
    // Its folder without a state: the thread that writes them may still be at one.
    let second = dir.at("second");
    std::fs::create_dir(&second).unwrap();
    for name in names_of(&written) {
        if written.join(&name).is_file() && !name.contains(".state") {
            std::fs::copy(written.join(&name), second.join(&name)).unwrap();
        }
    }
    // With no state of its own yet, its copy begins with the one it began from.
    {
        let early = Fresh::new("later-early");
        let _engine = held(&second);
        let _keeper = keeper(&early);
        let _sending = send_from(&second, &early, "keep.sock", 512);
        counted(&early, "keep.sock", total_from(&second, 1));
        let began = std::fs::read(state_of(&own, 1)).unwrap();
        assert!(std::fs::read(state_of(&early.at("copy"), 1)).unwrap() == began);
    }
    std::fs::copy(dir.at("2.state"), state_of(&second, 2)).unwrap();
    let engine = held(&second);
    let _keeper = keeper(&dir);
    let _sending = send_from(&second, &dir, "keep.sock", 512);
    counted(&dir, "keep.sock", total_from(&second, 1));
    let copy = dir.at("copy");
    assert!(!numbered(&copy.join(OWN), 1).exists());
    let list = std::fs::read_to_string(copy.join(format!("{OWN}.before"))).unwrap();
    assert_eq!(list.lines().count(), 3, "{list}");
    drop(engine);
    wait_for("the copy whole", || gone_path(&copy.join(OWN)).exists());
    assert_eq!(read_from_a_state(&copy, &dir.at("third")), (2, end));
}

/// A relay of whole messages that ends the link half way through the next message of each kind asked
/// for, in turn, and then waits for the test.
fn cuts_at(
    dir: &Fresh,
    kinds: Vec<fn(&Message) -> bool>,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let listener = UnixListener::bind(dir.at("relay.sock")).unwrap();
    let to = dir.at("keep.sock");
    let ((cut, was_cut), (go, gone_on)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        let mut kinds = kinds.into_iter().peekable();
        for from in listener.incoming() {
            let mut from = from.unwrap();
            let Ok(mut keeper) = UnixStream::connect(&to) else {
                continue;
            };
            let (mut back_from, mut back_to) =
                (keeper.try_clone().unwrap(), from.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut back_from, &mut back_to);
                let _ = back_to.shutdown(Shutdown::Both);
            });
            while let Ok(message) = Message::read(&mut from) {
                let mut bytes = Vec::new();
                message.send(&mut bytes).unwrap();
                let here = kinds.peek().is_some_and(|kind| kind(&message));
                let through = if here { bytes.len() / 2 } else { bytes.len() };
                if keeper.write_all(&bytes[..through]).is_err() || here {
                    if here {
                        kinds.next();
                        let _ = keeper.shutdown(Shutdown::Both);
                        let _ = from.shutdown(Shutdown::Both);
                        cut.send(()).unwrap();
                        let _ = gone_on.recv();
                    }
                    break;
                }
            }
            let _ = keeper.shutdown(Shutdown::Both);
            let _ = from.shutdown(Shutdown::Both);
        }
    });
    (was_cut, go)
}

/// Waits until the keeper has done with the connection before: it takes one at a time.
fn done_with(dir: &Fresh) {
    wait_for("the keeper to be free", || {
        let mut stream = UnixStream::connect(dir.at("keep.sock")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        // One it takes hears nothing until it says hello.
        !matches!(Message::read(&mut stream), Ok(Message::Refused { .. }))
    });
}

fn of_state(message: &Message) -> bool {
    matches!(message, Message::Whole { name, offset, .. } if name.ends_with(".state") && *offset > 0)
}

// Derivation: the link ends half way through a piece of the state the copy begins with, then of the
// list, then of the first bytes of its first file, and then of a later state. At each of the first three
// the folder has no file of the log, so no standby can begin on half of it; at the fourth the later state
// has no name. In the end the copy has both states, nothing half made, and a standby of it begins at the
// later one.
// REQ: OA-REG-151, OA-REG-156
#[test]
fn a_link_cut_in_the_state_the_list_the_first_file_and_a_later_state_leaves_a_copy_to_read() {
    let dir = Fresh::new("moments");
    let own = with_states(&dir);
    std::fs::rename(state_of(&own, 3), dir.at("3.state")).unwrap();
    let engine = held(&own);
    let _keeper = keeper(&dir);
    let (was_cut, go) = cuts_at(
        &dir,
        vec![
            of_state,
            |message| matches!(message, Message::Whole { name, .. } if name.ends_with(".before")),
            |message| matches!(message, Message::Data { name, .. } if name.ends_with(".000002")),
            |message| {
                of_state(message)
                    && matches!(message, Message::Whole { name, .. } if name.ends_with(".000003.state"))
            },
        ],
    );
    let _sending = send_from(&own, &dir, "relay.sock", 512);
    let copy = dir.at("copy");
    let log = |number| numbered(&copy.join(OWN), number);
    for moment in ["the state", "the list", "the first file"] {
        was_cut.recv_timeout(LIMIT).unwrap();
        done_with(&dir);
        assert!(!log(2).exists(), "cut in {moment}");
        go.send(()).unwrap();
    }
    counted(&dir, "relay.sock", total_from(&own, 0));
    std::fs::rename(dir.at("3.state"), state_of(&own, 3)).unwrap();
    was_cut.recv_timeout(LIMIT).unwrap();
    done_with(&dir);
    assert!(!state_of(&copy, 3).exists(), "half a state has no name");
    go.send(()).unwrap();
    wait_for("the later state", || state_of(&copy, 3).exists());
    for number in [2, 3] {
        let sent = std::fs::read(state_of(&own, number)).unwrap();
        assert!(
            std::fs::read(state_of(&copy, number)).unwrap() == sent,
            "{number}"
        );
    }
    assert!(!names_of(&copy).iter().any(|name| name.ends_with(".part")));
    drop(engine);
    wait_for("the copy whole", || gone_path(&copy.join(OWN)).exists());
    let direct = read_from_a_state(&own, &dir.at("direct"));
    assert_eq!(read_from_a_state(&copy, &dir.at("copied")), direct);
    assert_eq!(direct.0, 3);
}
