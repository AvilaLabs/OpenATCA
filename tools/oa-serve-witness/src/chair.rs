//! The chair of an engine of a session served from two machines (shell, row w5-04): `seat` with its
//! clocks and its record on the disk, the socket `seat.sock` on which the other engine asks it (`serve`),
//! and a thread for each of the two it asks. The program of an engine serves only while `Chair::serves`
//! says so at that moment. A seat whose record was last its own in another start of the machine is gated
//! (`Seat::gate`), and the record keeps that start until the gate has ended.
//!
//! The lease is looked at by two clocks. `Instant` stops while the machine sleeps and `/proc/uptime`
//! does not, so a yes holds only while both say that it is young. What binds a voter is by `Instant`
//! alone: a sleep only makes it longer.

use crate::folder::{self, boot_id, Folder};
use crate::rule::{Ended, No, Record, Ticket};
use crate::seat::{Peer, Seat, PAST_AFTER, SERVES, SILENT};
use crate::serve::{self, Door, Voter};
use crate::wire::{Answer, Request, ANSWERS, GREETS};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The socket of a seat's folder on which the other engine asks.
pub const SOCKET: &str = "seat.sock";
/// How often each of the two others is asked.
const ASKS_EVERY: Duration = Duration::from_millis(250);
/// For an answer, and for the ticket of a new connection.
const ANSWER_WITHIN: Duration = Duration::from_secs(1);
/// A connection on which nothing was asked for this long is made anew: the voter closes a silent one.
const IDLE: Duration = Duration::from_secs(3);
/// How long the word that a run has ended is tried for.
const TELLS_WITHIN: Duration = Duration::from_secs(2);
/// How long what a standby said of its place holds. It says it at each look at the log it follows, so one
/// that has said nothing for this long hangs, and the session is not asked for.
const READY_HOLDS: Duration = Duration::from_millis(2_500);
/// How often a standby tries its disk, and for how long one write that it took counts.
const TRIES_DISK_EVERY: Duration = Duration::from_millis(400);
const DISK_HOLDS: Duration = Duration::from_secs(1);
/// The longest a question waits for the trial write it needs, and then goes without ALONE.
const TRIAL_WAITED: Duration = Duration::from_millis(100);
/// The file of a seat's folder that a standby writes to try its disk.
const DISK_TRIED: &str = "disk";
/// How often the lease is looked at, and whether a question has become due.
const LOOKS_EVERY: Duration = Duration::from_millis(20);
/// How long a yes holds by `/proc/uptime`, which counts in steps of 10 ms.
const SERVES_BY_UPTIME: Duration = Duration::from_millis(1_490);

/// One moment by both clocks.
#[derive(Clone, Copy, Debug)]
struct Moment {
    /// By `Instant`, since the chair was opened.
    awake: Duration,
    /// By `/proc/uptime`; none when it cannot be read, and then no yes holds.
    uptime: Option<Duration>,
}

/// Until when the last yes holds, by both clocks.
#[derive(Default)]
struct Lease {
    awake: Duration,
    uptime: Duration,
}

impl Lease {
    /// A yes to the question sent at `sent`.
    fn take(&mut self, sent: Moment) {
        if let Some(uptime) = sent.uptime {
            self.awake = self.awake.max(sent.awake.saturating_add(SERVES));
            self.uptime = self.uptime.max(uptime.saturating_add(SERVES_BY_UPTIME));
        }
    }

    fn holds(&self, now: Moment) -> bool {
        now.awake < self.awake && now.uptime.is_some_and(|uptime| uptime < self.uptime)
    }
}

/// The seconds since the machine started, asleep ones too.
fn uptime() -> Option<Duration> {
    let mut text = String::new();
    let file = oa_sealed::open(Path::new("/proc/uptime")).ok()?;
    file.take(64).read_to_string(&mut text).ok()?;
    // As `123.45`: seconds and hundredths.
    let (seconds, hundredths) = text.split_ascii_whitespace().next()?.split_once('.')?;
    let hundredths = (hundredths.len() == 2).then_some(hundredths.parse::<u64>().ok()?)?;
    Some(Duration::from_secs(seconds.parse().ok()?) + Duration::from_millis(hundredths * 10))
}

/// What is run when the right to serve is gone.
type WhenLost = Box<dyn FnOnce() + Send>;

/// The other machine's copy of this engine's log, which the engine that serves waits on (OA-REG-157).
pub trait LogCopy: Send + Sync {
    /// How long the copy has said nothing.
    fn quiet(&self) -> Duration;
    /// Says that nothing waits for it, or that all does again.
    fn set_alone(&self, alone: bool);
    /// Whether it has on its disk all that the log held when it was last told that all waits again.
    fn caught_up(&self) -> bool;
}

/// What the lock is over.
struct State {
    seat: Seat,
    folder: Folder,
    /// This start of the machine.
    boot: Option<String>,
    door: Door,
    lease: Lease,
    /// It has had the right to serve.
    served: bool,
    /// When the standby last said its place.
    readied: Duration,
    /// The last moment both others answered with the other engine in step, or it first had the right.
    backed: Duration,
    /// It had it and has it no more. It never has it again in this run.
    over: bool,
    /// And that was by its own hand-over.
    handed: bool,
    /// Opened as a standby, which tries its disk, and when that last took a write.
    tries: bool,
    disk_took: Option<Duration>,
    /// A trial write is under way.
    trying: bool,
    copy: Option<Arc<dyn LogCopy>>,
    lost: Option<WhenLost>,
    /// It was started to begin a session.
    beginning: bool,
    /// The term in which a no named the other engine, to one whose own record did not know it.
    taken: Option<u64>,
    /// Why nothing more is said yes to and nothing is served.
    failed: Option<String>,
}

impl State {
    /// Whether it may serve at `now`, and what it has seen of that is kept.
    fn look(&mut self, engine: u8, now: Moment) -> bool {
        if now.awake.saturating_sub(self.readied) >= READY_HOLDS {
            (self.seat.ready, self.seat.whole) = (false, false);
        }
        let alone = self
            .seat
            .record()
            .is_some_and(|r| r.engine == engine && r.alone);
        let serves = !self.over
            && !self.seat.idle()
            && self.failed.is_none()
            && self.taken.is_none()
            && self.seat.serves(now.awake)
            && (alone || self.lease.holds(now));
        if serves && (!self.served || self.seat.others_back(now.awake)) {
            self.backed = now.awake;
        }
        self.over |= self.served && !serves;
        self.served |= serves;
        serves
    }

    /// Keeps the copy and the record in step, and ends ALONE when it may. The copy waits for nothing only
    /// while ALONE is in the record on the disk. To end it, all waits again first, then the copy has to get on
    /// its disk what the log then held, and only then the record changes.
    fn mind_alone(&mut self, engine: u8, now: Moment) {
        if self.failed.is_some() {
            return;
        }
        let mut may = self.lease.holds(now);
        if let Some(copy) = &self.copy {
            let silent = copy.quiet() >= SILENT;
            self.seat.copy_silent = silent;
            self.seat.copy_silent_since = now.awake.saturating_sub(copy.quiet());
            may &= !silent && self.seat.others_back(now.awake);
            let alone = self
                .seat
                .record()
                .is_some_and(|r| r.engine == engine && r.alone);
            copy.set_alone(alone && !may);
            may = may && copy.caught_up();
        }
        if may {
            if let Some(record) = self.seat.end_alone(now.awake) {
                self.write(&record);
            }
        }
    }

    /// From the next write on the record is this start's own: the gate has ended.
    fn own_start(&mut self) {
        self.folder.set_start(self.boot.clone());
    }

    /// Puts a record of the seat on the disk. After a write that failed nothing is known of the disk.
    fn write(&mut self, record: &Record) -> bool {
        match self.folder.write(record) {
            Ok(()) => true,
            Err(e) => {
                self.failed = Some(format!("the record cannot be written: {e}"));
                false
            }
        }
    }
}

/// What a chair is opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Engine,
    Standby,
    Nobody,
}

/// The seat of one engine while its program runs.
pub struct Chair {
    engine: u8,
    run: u64,
    start: Instant,
    /// The sockets of the other engine and the witness.
    others: [PathBuf; 2],
    state: Mutex<State>,
}

impl Chair {
    /// Takes the seat of `folder` for engine 1 or 2: answers on `folder/seat.sock` and asks the other
    /// engine on `other` and the witness on `witness`. It has no right to serve before a yes, unless its
    /// record says ALONE.
    pub fn open(
        folder: &Path,
        engine: u8,
        other: &Path,
        witness: &Path,
    ) -> Result<Arc<Self>, String> {
        Self::opened(folder, engine, other, witness, For::Engine)
    }

    /// As `open`, for the program of a standby (`Seat::stands_by`): a record that names this engine and says
    /// ALONE is refused.
    pub fn open_standby(
        folder: &Path,
        engine: u8,
        other: &Path,
        witness: &Path,
    ) -> Result<Arc<Self>, String> {
        Self::opened(folder, engine, other, witness, For::Standby)
    }

    /// As `open`, for a machine that runs no engine (`Seat::holds_only`): it answers, says its record and
    /// takes an order, and never comes to serve.
    pub fn open_idle(
        folder: &Path,
        engine: u8,
        other: &Path,
        witness: &Path,
    ) -> Result<Arc<Self>, String> {
        Self::opened(folder, engine, other, witness, For::Nobody)
    }

    fn opened(
        folder: &Path,
        engine: u8,
        other: &Path,
        witness: &Path,
        opened_for: For,
    ) -> Result<Arc<Self>, String> {
        if !matches!(engine, 1 | 2) {
            return Err(format!("engine {engine}: an engine is 1 or 2"));
        }
        let at = |e: io::Error| format!("{}: {e}", folder.display());
        let (mut held, record) = Folder::open(folder)?;
        // Another number at each start of the program, never 0.
        let run = serve::random()
            .map_err(|e| format!("/dev/urandom: {e}"))?
            .max(1);
        let mut seat = Seat::new(engine, run, record);
        if opened_for == For::Nobody {
            seat.holds_only();
        }
        if opened_for == For::Standby {
            let refused = |why| format!("{}: {why}", folder.display());
            seat.stands_by().map_err(refused)?;
        }
        let boot = boot_id();
        if record.is_some() && (boot.is_none() || held.start() != boot.as_deref()) {
            seat.gate();
        } else {
            held.set_start(boot.clone());
        }
        let chair = Arc::new(Self {
            engine,
            run,
            start: Instant::now(),
            others: [other.to_path_buf(), witness.to_path_buf()],
            state: Mutex::new(State {
                seat,
                folder: held,
                boot,
                door: Door::new().map_err(|e| format!("/dev/urandom: {e}"))?,
                lease: Lease::default(),
                served: false,
                backed: Duration::ZERO,
                readied: Duration::ZERO,
                over: false,
                handed: false,
                tries: opened_for == For::Standby,
                disk_took: None,
                trying: false,
                copy: None,
                lost: None,
                beginning: false,
                taken: None,
                failed: None,
            }),
        });
        let listener = serve::bind(folder, SOCKET).map_err(at)?;
        serve::listen(listener, Arc::clone(&chair)).map_err(at)?;
        for (peer, path) in [(Peer::Engine, other), (Peer::Witness, witness)] {
            let (theirs, path) = (Arc::clone(&chair), path.to_path_buf());
            thread("asks", move || theirs.asks(peer, &path))?;
        }
        let theirs = Arc::clone(&chair);
        thread("lease", move || theirs.watches())?;
        if opened_for == For::Standby {
            let (theirs, path) = (Arc::clone(&chair), folder.join(DISK_TRIED));
            theirs.tries_disk(&path);
            thread("disk", move || {
                while !theirs.serves() {
                    std::thread::sleep(TRIES_DISK_EVERY);
                    theirs.tries_disk(&path);
                }
            })?;
        }
        Ok(chair)
    }

    /// One write to the seat's disk, outside the lock: a disk that takes none is what this finds.
    fn tries_disk(&self, path: &Path) {
        let began = self.now().awake;
        let took = std::fs::File::create(path)
            .and_then(|mut file| file.write_all(b".").and_then(|()| file.sync_data()));
        if let Ok(mut state) = self.lock() {
            state.trying = false;
            if took.is_ok() {
                state.disk_took = Some(began);
                state.seat.disk_took(began);
            }
        }
    }

    /// Before a question to `peer` that only silence would make one for ALONE: a trial write of an engine's
    /// own, on a thread of its own, waited for [`TRIAL_WAITED`] at most. One that does not return is left,
    /// and no other is begun beside it. None is made while no such question is due.
    fn tries_before_alone(self: &Arc<Self>, peer: Peer) {
        let Ok(mut state) = self.lock() else {
            return;
        };
        if state.trying || !state.seat.wants_trial(peer, self.now().awake) {
            return;
        }
        state.trying = true;
        let path = state.folder.dir().join(DISK_TRIED);
        drop(state);
        let theirs = Arc::clone(self);
        if thread("tries", move || theirs.tries_disk(&path)).is_err() {
            if let Ok(mut state) = self.lock() {
                state.trying = false;
            }
            return;
        }
        let began = Instant::now();
        while began.elapsed() < TRIAL_WAITED && self.lock().is_ok_and(|state| state.trying) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// For the first engine of a session, on an empty folder: it asks the witness to take a new session,
    /// ALONE. `wait_mine` says when that is written by both, or why the witness would not.
    pub fn begin(&self) -> Result<(), String> {
        let number = || serve::random().map_err(|e| format!("/dev/urandom: {e}"));
        let mut session = [0; 16];
        let bytes = number()?.to_le_bytes().into_iter();
        for (to, from) in session.iter_mut().zip(bytes.chain(number()?.to_le_bytes())) {
            *to = from;
        }
        let mut state = self.lock()?;
        if !state.seat.begin(session) {
            return Err("the seat has a record: a session is begun with an empty folder".into());
        }
        state.beginning = true;
        Ok(())
    }

    /// Whether the engine may serve at this moment. Asked before every step and again before the frame
    /// goes out.
    pub fn serves(&self) -> bool {
        self.lock()
            .is_ok_and(|mut state| state.look(self.engine, self.now()))
    }

    /// The term it serves in; none when it may not serve at this moment.
    pub fn serving_term(&self) -> Option<u64> {
        let mut state = self.lock().ok()?;
        let serves = state.look(self.engine, self.now());
        serves
            .then(|| state.seat.record())
            .flatten()
            .map(|r| r.term)
    }

    /// Waits until the engine may serve. False after `timeout` without, or when it never will again. An
    /// error is why the program must end.
    pub fn wait_mine(&self, timeout: Duration) -> Result<bool, String> {
        let asked = Instant::now();
        loop {
            {
                let mut state = self.lock()?;
                if let Some(why) = &state.failed {
                    return Err(why.clone());
                }
                if state.look(self.engine, self.now()) {
                    return Ok(true);
                }
                if state.over {
                    return Ok(false);
                }
            }
            if asked.elapsed() >= timeout {
                return Ok(false);
            }
            std::thread::sleep(LOOKS_EVERY);
        }
    }

    /// The term in which the other engine serves, when the record or a no says so. One that is started
    /// again does not serve then; for one that stands by it is how things are.
    pub fn others_term(&self) -> Option<u64> {
        let state = self.lock().ok()?;
        let named = state.seat.record().filter(|r| r.engine != self.engine);
        state.taken.or(named.map(|r| r.term))
    }

    pub fn record(&self) -> Option<Record> {
        self.lock().ok()?.seat.record()
    }

    /// 1 or 2.
    pub fn engine(&self) -> u8 {
        self.engine
    }

    /// The number of this run of the engine, which the word that it has ended carries.
    pub fn run(&self) -> u64 {
        self.run
    }

    /// As the engine that serves: how long it has had nobody behind it, which is both others answering
    /// with the other engine in step.
    pub fn unbacked(&self) -> Duration {
        let backed = self.lock().map_or(Duration::ZERO, |state| state.backed);
        self.start.elapsed().saturating_sub(backed)
    }

    /// As the standby: whether it is in step with its feed and lacks nothing that was confirmed. It asks
    /// for the session only while it is. One opened as a standby is whole to the other engine only while its
    /// disk, too, has taken a write lately.
    pub fn set_ready(&self, ready: bool) {
        let now = self.now();
        if let Ok(mut state) = self.lock() {
            state.readied = now.awake;
            state.seat.ready = ready;
            let took = state.disk_took;
            let lately = |at| now.awake.saturating_sub(at) < DISK_HOLDS;
            let disk = !state.tries || took.is_some_and(lately);
            state.seat.whole = ready && disk;
        }
    }

    /// As the standby: a switch to it was ordered.
    pub fn order(&self) {
        if let Ok(mut state) = self.lock() {
            state.seat.ordered = true;
        }
    }

    /// As the engine that serves: from now on ALONE waits for `copy` and tells it.
    pub fn copy(&self, copy: Arc<dyn LogCopy>) {
        if let Ok(mut state) = self.lock() {
            state.copy = Some(copy);
            state.mind_alone(self.engine, self.now());
        }
    }

    /// Run once, on a thread of the chair, when it had the right to serve and has it no more. Not after
    /// `hand_over`.
    pub fn when_lost(&self, then: impl FnOnce() + Send + 'static) {
        if let Ok(mut state) = self.lock() {
            state.lost = Some(Box::new(then));
        }
    }

    /// Whether it had the right to serve and lost it, other than by `hand_over`.
    pub fn lost_it(&self) -> bool {
        self.lock().is_ok_and(|state| state.over && !state.handed)
    }

    /// Why `hand_over` would not be made now, none when it would.
    pub fn hand_over_refused(&self) -> Option<&'static str> {
        let Ok(mut state) = self.lock() else {
            return Some("its seat has failed");
        };
        let now = self.now();
        if !state.look(self.engine, now) {
            return Some("this engine does not serve");
        }
        state.seat.hand_over_refused(now.awake)
    }

    /// Why an order past the rule would be refused now (`Seat::past_refused`). It is not answered before
    /// this program has had [`PAST_AFTER`] to hear the other engine.
    pub fn past_refused(&self, wall: u64, log: u64) -> Result<(), String> {
        let now = self.now();
        if let Some(left) = PAST_AFTER.checked_sub(now.awake).filter(|t| !t.is_zero()) {
            return Err(format!(
                "this seat has not listened for the other engine long enough: order it again in {} s",
                left.as_secs() + 1
            ));
        }
        let state = self.lock()?;
        let refused = state.seat.past_refused(now.awake, wall, log);
        refused.map_or(Ok(()), |why| Err(why.into()))
    }

    /// How long ago the other engine was last heard, none when it has not been since this chair was opened.
    pub fn other_heard(&self) -> Option<Duration> {
        let now = self.now().awake;
        let state = self.lock().ok()?;
        state.seat.other_heard(now)
    }

    /// As a standby: how long the other engine has not been heard, since this chair was opened when it
    /// never was, and why this one does not take the session by itself (`Seat::held_back`).
    pub fn unheard(&self) -> (Duration, Option<&'static str>) {
        let now = self.now().awake;
        let Ok(state) = self.lock() else {
            return (Duration::ZERO, None);
        };
        let silent = state.seat.other_heard(now).unwrap_or(now);
        (silent, state.seat.held_back(now))
    }

    /// See `folder::order_on_record`.
    pub fn order_on_record(&self) -> u64 {
        self.lock()
            .map_or(0, |state| folder::order_on_record(state.folder.dir()))
    }

    pub fn put_order_on_record(&self, generation: u64) -> Result<(), String> {
        let state = self.lock()?;
        let put = folder::put_order_on_record(state.folder.dir(), generation);
        put.map_err(|e| format!("the order's record cannot be kept: {e}"))
    }

    /// The witness's record of this session in its last answer; none when it has not answered lately.
    pub fn witness_says(&self) -> Option<Option<Record>> {
        let now = self.now().awake;
        let state = self.lock().ok()?;
        let (ago, record) = state.seat.witness_heard(now)?;
        (ago < SILENT).then_some(record)
    }

    /// An order past the rule (`Seat::order_past`, which says what `wall` and `log` are): writes its record,
    /// and only then may the engine serve. An error is why nothing was ordered.
    pub fn order_past(&self, wall: u64, log: u64) -> Result<(), String> {
        let mut state = self.lock()?;
        let now = self.now();
        state.look(self.engine, now);
        if state.over || state.failed.is_some() {
            return Err("this engine has lost the right to serve: start it again".into());
        }
        let record = state.seat.order_past(now.awake, wall, log)?;
        state.own_start();
        state.taken = None;
        if !state.write(&record) {
            return Err(state.failed.clone().unwrap_or_default());
        }
        Ok(())
    }

    /// As the engine that serves: `Seat::give_up`, when its disk takes nothing. Once it has given up it says
    /// to both others that its run has ended, which frees the standby's yes to it. It has then lost the right
    /// as by any other loss, so the closure of `when_lost` runs.
    pub fn give_up(&self) -> Result<(), &'static str> {
        let mut state = self.lock().map_err(|_| "its seat has failed")?;
        let now = self.now();
        if !state.look(self.engine, now) {
            return Err("this engine does not serve");
        }
        state.seat.give_up(now.awake)?;
        state.over = true;
        let session = state.seat.record().map(|r| r.session);
        drop(state);
        let (engine, number, run) = (self.engine, self.run, self.run);
        for (path, session) in self.others.iter().cloned().zip([session; 2]) {
            let Some(session) = session else { continue };
            let word = Ended {
                session,
                number,
                engine,
                run,
            };
            // A thread that cannot be made leaves the standby to wait out its yes.
            let _ = thread("gives-up", move || {
                tell_ended(&path, word);
            });
        }
        Ok(())
    }

    pub fn gave_up(&self) -> bool {
        self.lock().is_ok_and(|state| state.seat.gave_up())
    }

    /// An ordered switch: writes the next term with the other engine's name, and serves no more. False
    /// when it may not, and then nothing has changed.
    pub fn hand_over(&self) -> bool {
        let Ok(mut state) = self.lock() else {
            return false;
        };
        let now = self.now();
        if !state.look(self.engine, now) {
            return false;
        }
        let Some(record) = state.seat.hand_over(now.awake) else {
            return false;
        };
        (state.over, state.handed) = (true, true);
        state.lost = None;
        state.write(&record)
    }

    // A thread that ended while it held the lock leaves the seat without a right to anything.
    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        self.state
            .lock()
            .map_err(|_| "a thread of the chair ended with its lock".into())
    }

    fn now(&self) -> Moment {
        Moment {
            awake: self.start.elapsed(),
            uptime: uptime(),
        }
    }

    /// Looks at the lease until it is gone and then says so.
    fn watches(&self) {
        loop {
            std::thread::sleep(LOOKS_EVERY);
            let Ok(mut state) = self.lock() else {
                return;
            };
            state.look(self.engine, self.now());
            // Not while the lease is gone: a record must not change after it.
            state.mind_alone(self.engine, self.now());
            let then = state.over.then(|| state.lost.take()).flatten();
            drop(state);
            if let Some(then) = then {
                then();
            }
        }
    }

    /// Asks `peer` on the socket `path`, one question at a time, for as long as the program runs.
    fn asks(self: &Arc<Self>, peer: Peer, path: &Path) {
        let mut line: Option<(UnixStream, Ticket, Instant)> = None;
        let mut due = Instant::now();
        loop {
            std::thread::sleep(LOOKS_EVERY);
            if Instant::now() < due {
                continue;
            }
            if line
                .as_ref()
                .is_some_and(|(.., used)| used.elapsed() > IDLE)
            {
                line = None;
            }
            // Before the question, so that its age does not count the connecting.
            if line.is_none() {
                line = dial(path).map(|(stream, ticket)| (stream, ticket, Instant::now()));
            }
            let Some((stream, ticket, used)) = &mut line else {
                due = Instant::now() + ASKS_EVERY;
                continue;
            };
            self.tries_before_alone(peer);
            let Ok(mut state) = self.lock() else {
                return;
            };
            // One that was told that the session is the other's does not ask for a term above it.
            let sent = self.now();
            let asked = match state.taken.is_some() || state.failed.is_some() {
                true => None,
                false => state.seat.ask(peer, sent.awake),
            };
            drop(state);
            let Some(question) = asked else {
                continue;
            };
            (due, *used) = (Instant::now() + ASKS_EVERY, Instant::now());
            match exchange(stream, *ticket, Request::Question(question)) {
                Some(answer) => self.take(peer, &answer, sent),
                None => {
                    // The connection is given up before another is made (OA-REG-143).
                    line = None;
                    if let Ok(mut state) = self.lock() {
                        state.seat.lost(peer);
                    }
                }
            }
        }
    }

    /// Takes the answer of `peer` to the question sent at `sent`: a yes is used only once its record is on
    /// the disk.
    fn take(&self, peer: Peer, answer: &Answer, sent: Moment) {
        let Ok(mut state) = self.lock() else {
            return;
        };
        let now = self.now();
        // A lease that ran out before this answer came is over, whatever the answer says.
        state.look(self.engine, now);
        if state.failed.is_some() {
            return;
        }
        if let Some(record) = state.seat.heard(peer, answer, now.awake) {
            if !state.seat.gated() {
                state.own_start();
            }
            if !state.write(&record) {
                return;
            }
            // One that has just given up has lost the right in the same look.
            state.look(self.engine, self.now());
        }
        if let Some(no) = answer.no {
            self.told_no(&mut state, no, answer.record);
        }
        let before = state.seat.record();
        if let Some(record) = state.seat.answered(peer, answer, sent.awake, now.awake) {
            if Some(record) != before && !state.write(&record) {
                return;
            }
            state.seat.written(record, sent.awake);
            state.lease.take(sent);
        }
        state.mind_alone(self.engine, now);
        state.look(self.engine, self.now());
    }

    /// What a no says beyond itself.
    fn told_no(&self, state: &mut State, no: No, theirs: Option<Record>) {
        let Some(mine) = state.seat.record() else {
            if state.beginning {
                state.failed = Some(format!(
                    "the witness does not take a new session ({no:?}): it holds one already"
                ));
            }
            return;
        };
        let newer = theirs
            .filter(|r| r.session == mine.session && r.engine != self.engine && r.term > mine.term);
        if mine.engine == self.engine && !state.served && !state.seat.idle() {
            state.taken = newer.map(|r| r.term).or(state.taken);
        }
    }
}

impl Voter for Chair {
    fn ticket(&self) -> Option<Ticket> {
        Some(self.lock().ok()?.door.next_ticket())
    }

    /// Answers the other engine, or takes the word that its run has ended.
    fn answer(
        &self,
        request: &Request,
        carried: Ticket,
        given: Ticket,
    ) -> Option<(Answer, Option<String>)> {
        let mut state = self.lock().ok()?;
        if !state.door.admits(request, carried, given) {
            return None;
        }
        let now = self.now();
        state.look(self.engine, now);
        let failed = state.failed.is_some();
        let (number, result) = match request {
            Request::Question(asked) => {
                state.seat.was_asked(asked.engine, now.awake);
                let result = match state.seat.judge(asked, now.awake) {
                    _ if failed => Err(No::Disk),
                    Err(no) => Err(no),
                    Ok(written) if written.is_none_or(|r| state.write(&r)) => {
                        // The yes binds from its sending, which is after the write.
                        state.seat.said_yes(written, asked.run, self.now().awake);
                        Ok(())
                    }
                    Ok(_) => Err(No::Disk),
                };
                (asked.number, result)
            }
            Request::Ended(word) if !failed => (word.number, state.seat.ended(word, now.awake)),
            Request::Ended(word) => (word.number, Err(No::Disk)),
        };
        state.look(self.engine, self.now());
        Some((state.seat.answer(result.err(), number), None))
    }

    // A disk that fails ends the program by `wait_mine` and by `when_lost`.
    fn lost(&self, _why: String) {}
}

fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let spawned = std::thread::Builder::new().name(name.into()).spawn(body);
    spawned
        .map(drop)
        .map_err(|e| format!("the thread {name} of the chair: {e}"))
}

/// A new connection to the voter on `path` and the ticket it gives.
fn dial(path: &Path) -> Option<(UnixStream, Ticket)> {
    let stream = UnixStream::connect(path).ok()?;
    stream.set_write_timeout(Some(ANSWER_WITHIN)).ok()?;
    let mut bytes = [0; GREETS];
    read_within(&stream, &mut bytes)?;
    Some((stream, Ticket::decode(&bytes)?))
}

/// The answer to `request`, none when there is none in time or it is not the answer to it.
fn exchange(mut stream: &UnixStream, ticket: Ticket, request: Request) -> Option<Answer> {
    let number = match request {
        Request::Question(asked) => asked.number,
        Request::Ended(word) => word.number,
    };
    let bytes = request.encode(ticket);
    stream.write_all(&bytes).ok()?;
    let mut bytes = [0; ANSWERS];
    read_within(stream, &mut bytes)?;
    Answer::decode(&bytes).filter(|answer| answer.number == number)
}

/// Says to the voter on `path` that a run of an engine has ended, tried for [`TELLS_WITHIN`]. Its answer,
/// none when none came: whoever says it goes on either way.
pub fn tell_ended(path: &Path, word: Ended) -> Option<Answer> {
    let asked = Instant::now();
    loop {
        let answer =
            dial(path).and_then(|(stream, ticket)| exchange(&stream, ticket, Request::Ended(word)));
        if answer.is_some() || asked.elapsed() >= TELLS_WITHIN {
            return answer;
        }
        std::thread::sleep(LOOKS_EVERY);
    }
}

/// Fills `bytes` within `ANSWER_WITHIN`, however they come.
fn read_within(mut stream: &UnixStream, mut bytes: &mut [u8]) -> Option<()> {
    let asked = Instant::now();
    while !bytes.is_empty() {
        let left = ANSWER_WITHIN.checked_sub(asked.elapsed())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let read = stream.read(bytes).ok().filter(|read| *read > 0)?;
        bytes = bytes.get_mut(read..)?;
    }
    Some(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn moment(awake: u64, uptime: u64) -> Moment {
        Moment {
            awake: Duration::from_millis(awake),
            uptime: Some(Duration::from_millis(uptime)),
        }
    }

    // REQ: OA-REG-144
    #[test]
    fn a_yes_holds_only_while_both_clocks_say_it_is_young() {
        let mut lease = Lease::default();
        assert!(!lease.holds(moment(0, 0)));
        lease.take(moment(1_000, 50_000));
        assert!(lease.holds(moment(2_490, 51_489)));
        assert!(!lease.holds(moment(2_500, 51_000)), "by Instant");
        // The machine slept for 30 s: `Instant` stood still.
        assert!(!lease.holds(moment(1_100, 80_100)), "by uptime");
        assert!(!lease.holds(moment(2_000, 51_490)));
        let unread = Moment {
            uptime: None,
            ..moment(1_100, 0)
        };
        assert!(!lease.holds(unread));
        lease.take(Moment {
            uptime: None,
            ..moment(9_000, 0)
        });
        assert!(!lease.holds(moment(9_100, 58_000)), "a yes with no clock");
        assert!(uptime().unwrap() > Duration::ZERO);
    }
}
