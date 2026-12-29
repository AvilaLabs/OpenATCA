//! Seats with their threads, sockets and clocks, and a witness, in one process. The two links of the engine
//! that serves go through relays of the test, which are cut.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_serve_witness::chair::{tell_ended, Chair, LogCopy};
use oa_serve_witness::folder::{boot_id, Folder};
use oa_serve_witness::rule::{Ended, No, Question, Record, Ticket};
use oa_serve_witness::serve;
use oa_serve_witness::wire::{Request, ANSWERS, GREETS};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// No test waits for a time: each waits for what it asks for, and this long at most.
const LIMIT: Duration = Duration::from_secs(30);

/// A folder of this process under the temporary directory, removed when it goes out of use.
struct Fresh(PathBuf);

impl Fresh {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-chair-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn until(what: &str, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < LIMIT, "not: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A witness that answers on a thread of the test for as long as the process runs.
fn witness(dir: PathBuf) -> PathBuf {
    let socket = dir.join("witness.sock");
    std::thread::spawn(move || serve::run(&dir));
    until("a witness", || UnixStream::connect(&socket).is_ok());
    socket
}

/// A link: what connects to `from` speaks with `to` until the link is cut.
#[derive(Clone)]
struct Link(Arc<AtomicBool>);

impl Link {
    fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    fn cut(&self, cut: bool) {
        self.0.store(cut, Ordering::SeqCst);
    }

    fn relay(&self, from: &Path, to: PathBuf) -> PathBuf {
        let listener = UnixListener::bind(from).unwrap();
        let link = self.clone();
        std::thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let Ok(far) = UnixStream::connect(&to) else {
                    continue;
                };
                link.copy(near.try_clone().unwrap(), far.try_clone().unwrap());
                link.copy(far, near);
            }
        });
        from.to_path_buf()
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
                    Ok(read) if to.write_all(bytes.get(..read).unwrap()).is_ok() => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    _ => break,
                }
            }
            let _ = from.shutdown(Shutdown::Both);
            let _ = to.shutdown(Shutdown::Both);
        });
    }
}

/// A witness, engine 1 that has begun a session and serves it, and engine 2 that stands by in step.
struct Three {
    dir: Fresh,
    witness: PathBuf,
    a: Arc<Chair>,
    b: Arc<Chair>,
    /// What engine 2's program says of its place; none when it hangs.
    says: Arc<Mutex<Option<bool>>>,
    /// Between the two engines, and between engine 1 and the witness.
    engines: Link,
    far: Link,
    /// When engine 1 was told that it serves no more.
    lost: mpsc::Receiver<Instant>,
}

fn three(name: &str) -> Three {
    three_with(name, Chair::open)
}

type Opens = fn(&Path, u8, &Path, &Path) -> Result<Arc<Chair>, String>;

/// [`three`] with engine 2 opened by `open`.
fn three_with(name: &str, open: Opens) -> Three {
    let dir = Fresh::new(name);
    let witness = witness(dir.join("w"));
    let (engines, far) = (Link::new(), Link::new());
    let to_b = engines.relay(&dir.join("to-b"), dir.join("b").join("seat.sock"));
    let to_a = engines.relay(&dir.join("to-a"), dir.join("a").join("seat.sock"));
    let to_w = far.relay(&dir.join("to-w"), witness.clone());
    let a = Chair::open(&dir.join("a"), 1, &to_b, &to_w).unwrap();
    let (tell, lost) = mpsc::channel();
    a.when_lost(move || tell.send(Instant::now()).unwrap());
    assert!(!a.serves(), "it has no record");
    a.begin().unwrap();
    assert_eq!(a.wait_mine(LIMIT), Ok(true));
    assert!(a.record().unwrap().alone);
    let b = open(&dir.join("b"), 2, &to_a, &witness).unwrap();
    until("engine 2 is enrolled", || b.record().is_some());
    // A standby says its place at each look, or it is no longer taken to be ready.
    let says = Arc::new(Mutex::new(Some(true)));
    let (theirs, chair) = (Arc::clone(&says), Arc::downgrade(&b));
    std::thread::spawn(move || {
        while let Some(chair) = chair.upgrade() {
            if let Some(ready) = *theirs.lock().unwrap() {
                chair.set_ready(ready);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let alone = |chair: &Chair| chair.record().is_some_and(|r| r.alone);
    until("ALONE is over", || !alone(&a) && !alone(&b));
    // Engine 1 learns that of engine 2 by its next answer, up to a question's time later.
    until("engine 1 has heard it", || a.hand_over_refused().is_none());
    assert!(!b.serves());
    Three {
        dir,
        witness,
        a,
        b,
        says,
        engines,
        far,
        lost,
    }
}

// REQ: OA-REG-144
#[test]
#[allow(clippy::explicit_write)]
fn cut_off_the_engine_that_serves_is_told_before_the_other_serves_and_does_not_serve_again() {
    let three = three("cut");
    three.engines.cut(true);
    three.far.cut(true);
    let cut = Instant::now();
    assert_eq!(three.b.wait_mine(LIMIT), Ok(true));
    let taken = Instant::now();
    let lost = three.lost.recv_timeout(LIMIT).unwrap();
    writeln!(
        std::io::stderr(),
        "cut off: told after {} ms, the other serves after {} ms",
        (lost - cut).as_millis(),
        (taken - cut).as_millis()
    )
    .unwrap();
    assert!(lost < taken);
    assert!(!three.a.serves());
    three.engines.cut(false);
    three.far.cut(false);
    until("it hears of the new term", || {
        three.a.record().is_some_and(|r| r.engine == 2)
    });
    assert_eq!(three.a.wait_mine(Duration::from_secs(2)), Ok(false));
    assert!(three.b.serves());
}

// Derivation: engine 1's questions bind the witness to its run, so engine 2 cut off from engine 1 is
// refused. The word for another run frees nobody. The word for that run is taken, and a word to a socket
// that nobody answers is given up after two seconds.
// REQ: OA-REG-143
#[test]
fn the_word_that_a_run_has_ended_is_taken_for_that_run_and_given_up_when_nobody_answers() {
    let three = three("ended");
    let record = three.a.record().unwrap();
    let word = |run| Ended {
        session: record.session,
        number: 9,
        engine: 1,
        run,
    };
    let told = |run| tell_ended(&three.witness, word(run)).unwrap().no;
    assert_eq!(told(three.a.run().wrapping_add(1)), Some(No::OtherRun));
    assert_eq!(told(three.a.run()), None);
    let asked = Instant::now();
    assert_eq!(tell_ended(&three.dir.join("nowhere"), word(1)), None);
    assert!(asked.elapsed() >= Duration::from_secs(2));
}

// Derivation: with engine 2 in step there is somebody behind engine 1; once engine 2 says that it is not
// whole there is nobody, and the time counts; in step again, it starts anew.
// REQ: OA-REG-144
#[test]
fn the_engine_that_serves_counts_how_long_it_has_had_nobody_behind_it() {
    let three = three("unbacked");
    let short = Duration::from_millis(500);
    until("backed", || three.a.unbacked() < short);
    *three.says.lock().unwrap() = Some(false);
    until("nobody behind", || {
        three.a.unbacked() > Duration::from_secs(1)
    });
    *three.says.lock().unwrap() = Some(true);
    until("backed again", || three.a.unbacked() < short);
}

// Derivation: engine 2 says that it is in step and then nothing, as one that hangs does while its seat's
// threads go on. Past 2.5 s it is nobody behind engine 1, and with engine 1 cut off it does not take the
// session. Saying its place again, it does.
// REQ: OA-REG-144
#[test]
fn a_standby_that_says_nothing_is_not_given_the_session() {
    let three = three("stale");
    *three.says.lock().unwrap() = None;
    until("aged", || three.a.unbacked() > Duration::from_secs(1));
    three.engines.cut(true);
    three.far.cut(true);
    assert_eq!(three.b.wait_mine(Duration::from_secs(3)), Ok(false));
    *three.says.lock().unwrap() = Some(true);
    assert_eq!(three.b.wait_mine(LIMIT), Ok(true));
}

// REQ: OA-REG-144
#[test]
fn a_hand_over_gives_the_other_the_session_and_is_no_loss() {
    let three = three("hand");
    three.b.order();
    until("handed over", || three.a.hand_over());
    assert!(!three.a.serves());
    assert_eq!(three.b.wait_mine(LIMIT), Ok(true));
    assert_eq!(three.b.record().map(|r| (r.term, r.engine)), Some((2, 2)));
    // Never told: what would have told it is dropped.
    assert!(three.lost.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(!three.a.hand_over(), "it has nothing to give");
}

// REQ: OA-REG-157
#[test]
fn an_engine_that_gives_up_is_followed_by_the_standby_with_the_witness_just_lost() {
    let three = three("gave");
    three.far.cut(true);
    assert_eq!(three.a.give_up(), Ok(()));
    assert!(!three.a.serves() && three.a.gave_up());
    assert_eq!(three.b.wait_mine(LIMIT), Ok(true));
    // It goes on answering, which is what the other serves by while the witness is unheard.
    std::thread::sleep(Duration::from_secs(3));
    assert!(three.b.serves() && !three.a.serves());
    // Its displays are closed as for any loss.
    assert!(three.lost.recv_timeout(LIMIT).is_ok());
}

// REQ: OA-REG-157
#[test]
fn an_engine_that_serves_alone_does_not_give_up() {
    let three = three("alone-stays");
    three.far.cut(true);
    until("ALONE", || three.a.record().is_some_and(|r| r.alone));
    assert_eq!(three.a.give_up(), Err("this engine serves ALONE"));
    assert!(three.a.serves());
}

// REQ: OA-REG-157
#[test]
fn a_standby_whose_disk_takes_no_write_is_not_given_the_session() {
    let three = three_with("no-disk", Chair::open_standby);
    let tried = three.dir.join("b").join("disk");
    std::fs::remove_file(&tried).unwrap();
    std::fs::create_dir(&tried).unwrap();
    // Past the second one write counts for, and the answers that say what came of it.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(three.a.give_up(), Err("the other engine is not in step"));
    assert!(three.a.serves() && !three.a.gave_up());
}

// REQ: OA-REG-144
#[test]
fn a_witness_that_holds_a_session_takes_no_second_one() {
    let three = three("second");
    let c = Chair::open(
        &three.dir.join("c"),
        1,
        &three.dir.join("nowhere"),
        &three.witness,
    )
    .unwrap();
    c.begin().unwrap();
    let why = c.wait_mine(LIMIT).unwrap_err();
    assert!(why.contains("does not take a new session"), "{why}");
    assert!(!c.serves());
    assert!(three.a.serves(), "the first is not disturbed");
    let why = three.a.begin().unwrap_err();
    assert!(why.contains("has a record"), "{why}");
}

/// A record on the disk of a seat or a witness, before it is opened.
fn given(dir: &Path, term: u64, engine: u8, alone: bool) {
    let (mut folder, _) = Folder::open(dir).unwrap();
    // Written in this start of the machine, unless a test says otherwise.
    folder.set_start(boot_id());
    folder
        .write(&Record {
            session: [7; 16],
            term,
            engine,
            alone,
        })
        .unwrap();
}

// REQ: OA-REG-144
#[test]
fn started_again_it_serves_alone_by_its_record_and_never_when_told_that_the_other_does() {
    let dir = Fresh::new("again");
    let nowhere = dir.join("nowhere");
    given(&dir.join("alone"), 1, 1, true);
    let alone = Chair::open(&dir.join("alone"), 1, &nowhere, &nowhere).unwrap();
    assert!(alone.serves(), "nobody is asked first");

    given(&dir.join("w"), 2, 2, false);
    let witness = witness(dir.join("w"));
    given(&dir.join("old"), 1, 1, false);
    let old = Chair::open(&dir.join("old"), 1, &nowhere, &witness).unwrap();
    until("it hears of the other", || old.others_term() == Some(2));
    // Long past the witness's wait, after which a term above the other's would be a yes.
    assert_eq!(old.wait_mine(Duration::from_secs(3)), Ok(false));
    assert_eq!(old.record().map(|r| (r.term, r.engine)), Some((1, 1)));
}

/// A record as above, from an earlier start of the machine.
fn given_before(dir: &Path, term: u64, engine: u8, alone: bool) {
    given(dir, term, engine, alone);
    let (mut folder, record) = Folder::open(dir).unwrap();
    folder.set_start(Some("0000".into()));
    folder.write(&record.unwrap()).unwrap();
}

/// The start of the machine that the record of `dir` has, read from its file.
fn start_of(dir: &Path) -> String {
    let text = std::fs::read_to_string(dir.join("record")).unwrap();
    let line = text.lines().find_map(|l| l.strip_prefix("start "));
    line.unwrap_or_default().to_owned()
}

// REQ: OA-REG-144
#[test]
fn after_a_start_of_the_machine_it_waits_for_the_other_engine_and_not_for_the_witness() {
    let dir = Fresh::new("gated");
    let nowhere = dir.join("nowhere");
    given(&dir.join("w"), 1, 1, true);
    let witness = witness(dir.join("w"));
    given_before(&dir.join("a"), 1, 1, true);
    let to_b = dir.join("b").join("seat.sock");
    let a = Chair::open(&dir.join("a"), 1, &to_b, &witness).unwrap();
    // ALONE on its record, and with the witness there.
    assert_eq!(a.wait_mine(Duration::from_secs(3)), Ok(false));
    assert_eq!(start_of(&dir.join("a")), "0000", "it still waits");

    // Both machines started again at once: each hears the other, and the one of the record serves.
    given_before(&dir.join("b"), 1, 1, false);
    let b = Chair::open(
        &dir.join("b"),
        2,
        &dir.join("a").join("seat.sock"),
        &nowhere,
    )
    .unwrap();
    assert_eq!(a.wait_mine(LIMIT), Ok(true));
    assert_eq!(Some(start_of(&dir.join("a"))), boot_id());
    until("engine 2 has heard it", || {
        Some(start_of(&dir.join("b"))) == boot_id()
    });
    assert!(!b.serves());
}

// REQ: OA-REG-144
#[test]
fn an_order_past_the_rule_is_on_the_disk_before_the_engine_serves() {
    let dir = Fresh::new("past");
    let nowhere = dir.join("nowhere");
    given_before(&dir.join("b"), 3, 1, false);
    let b = Chair::open(&dir.join("b"), 2, &nowhere, &nowhere).unwrap();
    assert!(!b.serves());
    let why = b.order_past(1_000, 2_000).unwrap_err();
    assert!(why.contains("behind its log"), "{why}");
    b.order_past(2_000, 1_000).unwrap();
    assert!(b.serves());
    // Twice the seconds, plus one for engine 2, above the low 24 bits.
    let written = b.record().unwrap();
    assert_eq!(
        (written.term, written.engine, written.alone),
        ((4_001 << 24) + 1, 2, true)
    );
    assert_eq!(
        oa_serve_witness::folder::read(&dir.join("b")),
        Ok(Some(written))
    );
    assert_eq!(Some(start_of(&dir.join("b"))), boot_id());
}

// REQ: OA-REG-143
#[test]
fn a_question_on_a_connection_that_was_given_up_is_not_answered_once_a_newer_one_was() {
    let dir = Fresh::new("late");
    let nowhere = dir.join("nowhere");
    let _chair = Chair::open(&dir.join("a"), 1, &nowhere, &nowhere).unwrap();
    let line = || {
        let mut stream = UnixStream::connect(dir.join("a").join("seat.sock")).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let mut bytes = [0; GREETS];
        stream.read_exact(&mut bytes).unwrap();
        (stream, Ticket::decode(&bytes).unwrap())
    };
    let asks = |(stream, ticket): &mut (UnixStream, Ticket)| {
        let question = Request::Question(Question {
            session: [7; 16],
            number: 1,
            engine: 2,
            run: 9,
            term: 1,
            alone: false,
            enrol: true,
        });
        stream.write_all(&question.encode(*ticket)).unwrap();
        stream.read(&mut [0; ANSWERS]).unwrap()
    };
    let (mut older, mut newer) = (line(), line());
    assert_eq!(asks(&mut newer), ANSWERS);
    assert_eq!(asks(&mut older), 0, "answered");
}

/// A copy of the log as the test says it is.
#[derive(Default)]
struct Kept {
    quiet_s: AtomicU64,
    behind: AtomicBool,
    alone: AtomicBool,
}

impl LogCopy for Kept {
    fn quiet(&self) -> Duration {
        Duration::from_secs(self.quiet_s.load(Ordering::SeqCst))
    }

    fn set_alone(&self, alone: bool) {
        self.alone.store(alone, Ordering::SeqCst);
    }

    fn caught_up(&self) -> bool {
        !self.behind.load(Ordering::SeqCst)
    }
}

// Derivation: both seats answer throughout, so without a copy nothing would say ALONE. The copy is told that
// nothing waits for it only with ALONE on the disk, and ALONE stays there until the copy has caught up, with
// all waiting for it again from before that.
// REQ: OA-REG-157
#[test]
fn alone_is_asked_for_a_silent_copy_and_ends_only_once_it_has_caught_up() {
    let three = three("copy");
    let copy = Arc::new(Kept::default());
    three.a.copy(Arc::clone(&copy) as Arc<dyn LogCopy>);
    let written = || three.a.record().is_some_and(|r| r.alone);
    let told = || copy.alone.load(Ordering::SeqCst);
    assert!(!written() && !told());
    copy.quiet_s.store(10, Ordering::SeqCst);
    until("ALONE is told", told);
    assert!(written() && three.a.serves() && !three.b.serves());
    copy.behind.store(true, Ordering::SeqCst);
    copy.quiet_s.store(0, Ordering::SeqCst);
    until("all waits again", || !told());
    std::thread::sleep(Duration::from_secs(1));
    assert!(written() && !told(), "the copy is behind");
    copy.quiet_s.store(10, Ordering::SeqCst);
    until("silent again, nothing waits", told);
    copy.quiet_s.store(0, Ordering::SeqCst);
    copy.behind.store(false, Ordering::SeqCst);
    until("ALONE is over", || !written());
    assert!(!told() && three.a.serves());
}

// Derivation: a chair with no engine on a record that names it and says ALONE does not come to serve. The
// first line of an order is not answered in its first five seconds, which it says.
// REQ: OA-REG-144
#[test]
fn a_chair_with_no_engine_never_serves_and_answers_an_order_only_when_it_has_listened() {
    let dir = Fresh::new("idle");
    let nowhere = dir.join("nowhere");
    given(&dir.join("a"), 1, 1, true);
    let chair = Chair::open_idle(&dir.join("a"), 1, &nowhere, &nowhere).unwrap();
    assert_eq!(chair.wait_mine(Duration::from_millis(100)), Ok(false));
    assert!(!chair.lost_it());
    assert_eq!(chair.other_heard(), None);
    let early = chair.past_refused(2, 1).unwrap_err();
    assert!(early.ends_with("order it again in 5 s"), "{early}");
}
