//! A supervisor on each of two machines (OA-REG-140, OA-REG-144). Each keeps one engine under it, with the
//! sender of that engine's log and the keeper of the other's (`oa-log-link`), as processes that go on when
//! it is gone. It decides what the engine is started as, from the record in its seat's folder and the logs
//! there are, ends one that hangs, says that a run has ended, and takes an operator's order where the
//! engine serves. The decisions are functions of their own, first; the rest runs the processes. Shell.
//!
//! While no engine runs here a program that holds the seat and reads no log (`--hold-seat`) does, so that
//! the other machine hears this one. An operator's order past the rule is in [`order`].
//!
//! In `DIR` each life of the engine has its log in a folder of its own, `DIR/<n>`, and each copy of the
//! other's is in `DIR/copies/<n>`. No folder is used again for another log and none is removed.

mod order;

use crate::serving::HAND_OVER;
use crate::supervisor::{
    hear_orders, highest_number, tell, Engine, Event, Silence, LOOK, SILENT, START_AGAIN,
};
use oa_regional_session::input_log_file::durable_path;
use oa_regional_session::standby::{served_path, LOG_FILE};
use oa_serve_witness::chair::{tell_ended, SOCKET};
use oa_serve_witness::folder;
use oa_serve_witness::rule::{Ended, Record};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// How often one that waits for a log says so.
const SAYS_EVERY: Duration = Duration::from_secs(60);
/// A standby that has said where it is and then nothing for this long hangs.
const STANDBY_SILENT: Duration = Duration::from_secs(10);
/// How long an engine that has stopped, or was told to hand over, is left to end.
const ENDING_WITHIN: Duration = Duration::from_secs(10);
/// How long the sender is left to send what a session that has ended last wrote.
const LAST_BYTES: Duration = Duration::from_millis(500);
/// The longest wait from one new copy folder to the next, while no standby comes in step.
const COPIES_AT_MOST: Duration = Duration::from_secs(600);
/// The number under which the lines of the program that holds the seat come; lives count from 1.
const HOLDER: usize = 0;

/// How long a supervisor waits for a log of the other engine before it resumes its own engine's. An engine
/// started again at once could get back its own yes before the standby has asked, and the picture would
/// then wait for the whole rebuild, about 50 s at 10,000 aircraft.
pub const WAITS_FOR_THE_OTHER: Duration = Duration::from_secs(5);

/// What a supervisor finds when its machine has no engine.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    /// The record in the seat's folder.
    pub record: Option<Record>,
    /// The engine of this machine, 1 or 2.
    pub engine: u8,
    /// It was told to begin a session and has not tried to.
    pub begin: bool,
    /// There is a log of an engine that ran here.
    pub own_log: bool,
    /// A log of the other engine has come into the copy made for this start.
    pub other_log: bool,
    /// How long it has waited for that log.
    pub waited: Duration,
    /// The last resume here ended `not mine`.
    pub not_mine: bool,
    /// The seat's record was last its own in another start of this machine (`Seat::gate`).
    pub gated: bool,
}

/// What is to be started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// An engine that begins a session.
    Begin,
    /// An engine that goes on with the newest log here (OA-REG-109).
    Resume,
    /// A standby of the other's log.
    Standby,
    /// Nothing yet.
    Wait,
}

pub fn starts(found: &Found) -> Start {
    match by_the_record(found) {
        // It waits for the other engine before it may serve: the seat is held until it has answered.
        Start::Resume if found.gated => Start::Wait,
        start => start,
    }
}

fn by_the_record(found: &Found) -> Start {
    let mine = found.record.filter(|r| r.engine == found.engine);
    let may_resume = mine.is_some() && found.own_log && !found.not_mine;
    if mine.is_some_and(|r| r.alone) {
        // Nobody else can go on, and no standby may be opened on this record.
        if may_resume {
            Start::Resume
        } else {
            Start::Wait
        }
    } else if found.record.is_none() && found.begin {
        Start::Begin
    } else if found.other_log {
        Start::Standby
    } else if may_resume && found.waited >= WAITS_FOR_THE_OTHER {
        Start::Resume
    } else {
        Start::Wait
    }
}

/// What the silence of the engine here, whose last frame was at `last`, calls for. One whose record says
/// that it serves ALONE is left to an operator: nothing takes over from it, and ending it costs the
/// rebuild. One that has made no frame is not silent.
pub fn hung(last: Option<Instant>, now: Instant, record: Option<Record>, engine: u8) -> Silence {
    match last {
        Some(at) if now.duration_since(at) >= SILENT => {
            if record.is_some_and(|r| r.engine == engine && r.alone) {
                Silence::Leave
            } else {
                Silence::End
            }
        }
        _ => Silence::None,
    }
}

/// The life an engine here is started again from: the newest that has come to serve, by its mark, and none
/// if that one closed its session.
pub fn gone_on_with(dir: &Path, lives: usize) -> Option<usize> {
    let log = |life: &usize| dir.join(life.to_string()).join(LOG_FILE);
    let newest = (1..=lives).rev().find(|l| served_path(&log(l)).exists());
    newest.filter(|l| !durable_path(&log(l)).exists())
}

/// What a supervisor says while it starts nothing.
pub fn waits_for(found: &Found) -> &'static str {
    let mine = found.record.filter(|r| r.engine == found.engine);
    if found.gated && found.engine == 1 {
        "this machine was started again: waiting to hear engine 2"
    } else if found.gated {
        "this machine was started again: waiting to hear engine 1"
    } else if mine.is_some_and(|r| r.alone) {
        "its record says that it serves ALONE and there is no log here to go on with: no log of the other \
         engine is taken, and an operator is needed"
    } else {
        "waiting for a log of the other engine"
    }
}

/// Whether a standby whose last `follows` line came at `followed` hangs. One that has said none is still
/// coming to the log.
pub fn standby_hung(followed: Option<Instant>, now: Instant) -> bool {
    followed.is_some_and(|at| now.duration_since(at) >= STANDBY_SILENT)
}

/// The run in the line an engine with a seat says at its start.
pub fn said_run(line: &str) -> Option<u64> {
    let mut cells = line.split('\t');
    (cells.next() == Some("run")).then_some(())?;
    cells.nth(1)?.parse().ok()
}

/// The wait after a new copy folder, when the one before it was `last`.
pub fn copies_wait(last: Duration) -> Duration {
    (last * 2).clamp(START_AGAIN, COPIES_AT_MOST)
}

/// Whether what `stat -f -c "%a %b"` says of a file system leaves a tenth of it free; true for what it
/// cannot be read from.
pub fn tenth_free(said: &str) -> bool {
    let mut words = said.split_ascii_whitespace();
    let mut number = || words.next()?.parse::<u128>().ok();
    number()
        .zip(number())
        .is_none_or(|(free, all)| free * 10 >= all)
}

/// Whether the file system of `dir` has a tenth of it free.
fn room(dir: &Path) -> bool {
    // seal-allow: asks the system for the free blocks of a folder this program keeps
    let mut stat = Command::new("stat");
    let said = stat.args(["-f", "-c", "%a %b"]).arg(dir).output();
    said.ok()
        .is_none_or(|said| tenth_free(&String::from_utf8_lossy(&said.stdout)))
}

/// The new copy folders of the keeper: one that is due waits longer each time until a standby has come in
/// step, so that one that fails again and again does not fill the disk.
#[derive(Default)]
struct Renewal {
    due: bool,
    made: Option<Instant>,
    wait: Duration,
    /// When it was last said that there is no room.
    full: Option<Instant>,
}

impl Renewal {
    /// Whether the folder that is due is to be made now, in `dir`.
    fn now(&mut self, dir: &Path) -> bool {
        if !self.due || self.made.is_some_and(|at| at.elapsed() < self.wait) {
            return false;
        }
        if !room(dir) {
            if self.full.is_none_or(|at| at.elapsed() >= SAYS_EVERY) {
                println!(
                    "no new copy: less than a tenth of the disk of {} is free",
                    dir.display()
                );
                self.full = Some(Instant::now());
            }
            return false;
        }
        (self.due, self.made) = (false, Some(Instant::now()));
        self.wait = copies_wait(self.wait);
        true
    }
}

/// The word that the run `run` of the engine here has ended, for the witness and the other engine. None
/// for a run whose number was never said, or with no record, since then no voter can be bound to it.
pub fn ended_word(record: Option<Record>, engine: u8, run: Option<u64>) -> Option<Ended> {
    let (session, run) = (record?.session, run?);
    Some(Ended {
        session,
        number: run,
        engine,
        run,
    })
}

/// The word to the engine here for an operator's `switch`, or why the order is not taken here.
pub fn orders(serving: bool, record: Option<Record>, engine: u8) -> Result<&'static str, String> {
    if serving {
        return Ok(HAND_OVER);
    }
    Err(match record.filter(|r| r.engine != engine) {
        Some(r) => format!("engine {} serves: order it at its machine", r.engine),
        None => "the engine here does not serve: order it at the machine that does".to_owned(),
    })
}

/// What a supervisor of one of two machines is given.
pub struct Pair<'a> {
    pub dir: &'a Path,
    /// The options of each engine, its seat among them.
    pub options: Vec<String>,
    /// The folder of the seat, the engine's number, and the sockets of the other engine's seat and of the
    /// witness.
    pub seat: (PathBuf, u8, PathBuf, PathBuf),
    /// The program of the log link, and the sockets to the other machine's keeper and from its sender.
    pub log_link: PathBuf,
    pub to_other: PathBuf,
    pub from_other: PathBuf,
    /// Begin a session if the seat has no record.
    pub begin: bool,
}

/// Removes the socket on which a `command` of the log link given `socket` listens. A keeper or a sender
/// left by a supervisor that was killed then ends by itself. The seat's folder is held by this
/// supervisor, so nobody else has a right to one.
fn free_socket(command: &str, socket: &Path) -> Result<(), String> {
    let mut listens = socket.as_os_str().to_owned();
    if command == "send" {
        listens.push(".answers");
    }
    match std::fs::remove_file(&listens) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", Path::new(&listens).display()))
        }
        _ => Ok(()),
    }
}

/// A program of the log link that runs, or ran.
#[derive(Default)]
struct Carrier {
    child: Option<Child>,
    started: Option<Instant>,
}

impl Carrier {
    /// Ends it, if it runs, so that the next is started at once.
    fn stop(&mut self) {
        // One that ran nothing, or ended by itself, is still not started again at once.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            self.started = None;
        }
    }

    /// The status it ended with, once.
    fn ended(&mut self) -> Option<ExitStatus> {
        let status = self.child.as_mut()?.try_wait().ok().flatten()?;
        self.child = None;
        Some(status)
    }

    /// Starts it if it does not run, at most each [`START_AGAIN`].
    fn keep(&mut self, program: &Path, args: [&Path; 2], role: (&str, usize)) {
        let lately = self.started.is_some_and(|at| at.elapsed() < START_AGAIN);
        if self.child.is_some() || lately {
            return;
        }
        self.started = Some(Instant::now());
        let (command, number) = role;
        // One started by the supervisor before this one, just before it was killed, may have taken the
        // socket since this supervisor began.
        if let Err(e) = free_socket(command, args[1]) {
            println!("{command}\t{number}\tNOT STARTED: {e}");
            return;
        }
        // seal-allow: starts the log link this program was given, on its folder and socket
        let mut link = Command::new(program);
        link.arg(command).args(args);
        link.stdin(Stdio::null()).stdout(Stdio::null());
        match link.spawn() {
            Ok(child) => {
                println!("{command}\t{number}\t{}", child.id());
                self.child = Some(child);
            }
            Err(e) => println!("{command}\t{number}\tNOT STARTED: {e}"),
        }
    }
}

/// What an engine has said, and been told, by which it is judged.
struct Watched {
    start: Start,
    /// It has made a frame or taken the session.
    served: bool,
    /// As a standby, when it last said where it is.
    followed: Option<Instant>,
    /// The last from which silence is counted.
    last: Option<Instant>,
    /// Since when it has been ending: it said `stopped`, or was told to hand over.
    ending: Option<Instant>,
    /// It was told to hand over.
    handing: bool,
}

impl Watched {
    fn new(start: Start) -> Self {
        Self {
            start,
            served: false,
            followed: None,
            last: None,
            ending: None,
            handing: false,
        }
    }

    fn line(&mut self, word: &str, now: Instant) {
        match word.split('\t').next() {
            Some("frame") => {
                // One that is ending may make one more and then answers on with none.
                self.last = self.ending.is_none().then_some(now);
                self.served = true;
            }
            // A standby that takes the session and then makes no frame hangs as well.
            Some("taken") => {
                self.served = true;
                self.last = (self.start == Start::Standby).then_some(now);
            }
            Some("follows") => self.followed = Some(now),
            // It gives its frames up itself.
            Some("stopped") => {
                (self.last, self.ending) = (None, self.ending.or(Some(now)));
            }
            Some(word) if word.starts_with("SWITCH REFUSED") => {
                (self.handing, self.ending) = (false, None);
            }
            _ => {}
        }
    }

    fn told_to_hand_over(&mut self, now: Instant) {
        (self.handing, self.last, self.ending) = (true, None, Some(now));
    }

    /// Whether it has been ending too long.
    fn over(&self, now: Instant) -> bool {
        self.ending
            .is_some_and(|at| now.duration_since(at) >= ENDING_WITHIN)
    }
}

/// The engine of this machine as it is now.
struct Life {
    engine: Engine,
    watched: Watched,
    run: Option<u64>,
    told_silent: bool,
    /// The copy it follows, for a standby.
    copy: usize,
}

/// One machine of the two.
struct Machine<'a> {
    of: &'a Pair<'a>,
    send: Sender<Event>,
    life: Option<Life>,
    /// The number of the newest life, and of the copy the keeper writes.
    lives: usize,
    copy: usize,
    sender: Carrier,
    keeper: Carrier,
    begin: bool,
    not_mine: bool,
    /// Since when there is no engine, when the last was started and when waiting was last said.
    none_since: Instant,
    started: Option<Instant>,
    said: Option<Instant>,
    /// The program that holds the seat while there is no engine, and when it was last started.
    holder: Option<Engine>,
    held: Option<Instant>,
    /// What that program last said of the witness.
    witness: Option<String>,
    /// An order past the rule that was typed, and the log it goes on with once it is given.
    past: Option<order::Past>,
    ordered: Option<PathBuf>,
    renewal: Renewal,
}

/// Whether the folder holds a log that can be followed or gone on with: a file of it.
fn holds_log(folder: &Path) -> bool {
    let numbered = |name: &str| {
        let number = name
            .strip_prefix(LOG_FILE)
            .and_then(|n| n.strip_prefix('.'));
        number.is_some_and(|n| n.len() == 6 && n.bytes().all(|b| b.is_ascii_digit()))
    };
    // seal-allow: the names in a folder this program keeps; nothing in them is read
    let names = std::fs::read_dir(folder).into_iter().flatten().flatten();
    names
        .filter_map(|entry| entry.file_name().into_string().ok())
        .any(|name| name == LOG_FILE || numbered(&name))
}

impl Pair<'_> {
    fn folder(&self, life: usize) -> PathBuf {
        self.dir.join(life.to_string())
    }

    fn copy(&self, copy: usize) -> PathBuf {
        self.dir.join("copies").join(copy.to_string())
    }

    /// Keeps the engine of this machine until its session ends.
    pub fn run(&self) -> Result<ExitCode, String> {
        let (seat, ..) = &self.seat;
        // The holder of a supervisor that has just ended takes a moment to see that it has.
        let asked = Instant::now();
        while UnixStream::connect(seat.join(SOCKET)).is_ok() {
            if asked.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(LOOK);
                continue;
            }
            return Err(format!(
                "{}: an engine is still there on this seat; no second one is started",
                seat.display()
            ));
        }
        let failed = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        std::fs::create_dir_all(self.dir.join("copies")).map_err(failed)?;
        free_socket("keep", &self.from_other)?;
        free_socket("send", &self.to_other)?;
        let (send, events) = channel();
        hear_orders(send.clone());
        let mut machine = Machine {
            of: self,
            send,
            life: None,
            lives: highest_number(self.dir)?,
            copy: highest_number(&self.dir.join("copies"))? + 1,
            sender: Carrier::default(),
            keeper: Carrier::default(),
            begin: self.begin,
            not_mine: false,
            none_since: Instant::now(),
            started: None,
            said: None,
            holder: None,
            held: None,
            witness: None,
            past: None,
            ordered: None,
            renewal: Renewal::default(),
        };
        // First of all, before any log is looked at.
        machine.hold()?;
        machine.until_the_end(&events)
    }
}

impl Machine<'_> {
    fn until_the_end(&mut self, events: &Receiver<Event>) -> Result<ExitCode, String> {
        loop {
            match events.recv_timeout(LOOK) {
                Ok(Event::Line(number, line)) => self.heard(number, &line),
                Ok(Event::Ended(number)) => {
                    if self.ended(number)? {
                        std::thread::sleep(LAST_BYTES);
                        self.sender.stop();
                        self.keeper.stop();
                        println!("the session has ended");
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                Ok(Event::Order) => self.order(),
                Ok(Event::Past(past)) => self.order_past(past),
                // The session is to end: a well ended engine that was not to hand over ends it.
                Ok(Event::Close) => self.life.iter_mut().for_each(|life| {
                    tell(&mut life.engine, "close");
                }),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("no engine is heard".into()),
            }
            self.carry();
            if self.life.is_none() {
                self.start()?;
            }
            if self.life.is_none() {
                self.hold()?;
            }
            self.judge_silence()?;
        }
    }

    fn record(&self) -> Option<Record> {
        folder::read(&self.of.seat.0).ok().flatten()
    }

    /// Runs the keeper, and the sender of an engine that serves. A keeper that ended by itself has refused
    /// what it was sent, or cannot write: the next has a new folder, and a standby of the old one is ended.
    fn carry(&mut self) {
        if self
            .keeper
            .ended()
            .is_some_and(|status| status.code().is_some())
        {
            println!("keep\t{}\tended by itself", self.copy);
            self.new_copy();
        }
        if self.renewal.now(self.of.dir) {
            self.renew_copy();
        }
        let copy = self.of.copy(self.copy);
        let args = [copy.as_path(), self.of.from_other.as_path()];
        self.keeper
            .keep(&self.of.log_link, args, ("keep", self.copy));
        let _ = self.sender.ended();
        if let Some(life) = self.life.as_ref().filter(|life| life.watched.served) {
            let folder = self.of.folder(life.engine.number);
            let args = [folder.as_path(), self.of.to_other.as_path()];
            self.sender
                .keep(&self.of.log_link, args, ("send", life.engine.number));
        }
    }

    /// The keeper is due a new, empty folder.
    fn new_copy(&mut self) {
        self.renewal.due = true;
    }

    fn renew_copy(&mut self) {
        self.keeper.stop();
        self.copy += 1;
        let stale = self.record().is_none_or(|r| r.engine != self.of.seat.1);
        if let Some(life) = self.life.as_mut() {
            let standby = !life.watched.served && life.watched.start == Start::Standby;
            if stale && standby && life.copy < self.copy {
                let _ = life.engine.child.kill();
            }
        }
    }

    /// Starts the program that holds the seat, if it does not run.
    fn hold(&mut self) -> Result<(), String> {
        // Looked at here: the end of its output may also be that of one that was ended before it.
        let ended = |holder: &mut Engine| holder.child.try_wait().ok().flatten().is_some();
        if self.holder.as_mut().is_some_and(ended) {
            println!("seat\t{HOLDER}\tended by itself");
            self.holder = None;
        }
        let lately = self.held.is_some_and(|at| at.elapsed() < START_AGAIN);
        if self.holder.is_some() || lately {
            return Ok(());
        }
        let program = std::env::current_exe().map_err(|error| format!("this program: {error}"))?;
        // seal-allow: starts this program again to hold the seat; its options are this program's own
        let mut command = Command::new(program);
        command.arg("--hold-seat").args(&self.of.options);
        let holder = Engine::start(command, HOLDER, &self.send)?;
        println!("seat\t{HOLDER}\t{}", holder.child.id());
        (self.holder, self.held) = (Some(holder), Some(Instant::now()));
        Ok(())
    }

    /// Ends the program that holds the seat, for an engine's program that is about to.
    fn unhold(&mut self) {
        if let Some(mut holder) = self.holder.take() {
            let _ = holder.child.kill();
            let _ = holder.child.wait();
            self.held = None;
        }
    }

    /// Starts the engine, when it is time and there is something to start it as.
    fn start(&mut self) -> Result<(), String> {
        if self.started.is_some_and(|at| at.elapsed() < START_AGAIN) {
            return Ok(());
        }
        let copy = self.of.copy(self.copy);
        if copy.join(format!("{LOG_FILE}.gone")).exists() {
            self.new_copy();
        }
        let own = gone_on_with(self.of.dir, self.lives);
        let found = Found {
            record: self.record(),
            engine: self.of.seat.1,
            begin: self.begin,
            own_log: own.is_some(),
            // A copy that is to be left for a new one is followed by nobody.
            other_log: !self.renewal.due && holds_log(&copy),
            waited: self.none_since.elapsed(),
            not_mine: self.not_mine,
            gated: !folder::of_this_start(&self.of.seat.0),
        };
        let start = match self.ordered {
            Some(_) => Start::Resume,
            None => starts(&found),
        };
        if start == Start::Wait {
            if self.none_since.elapsed() >= WAITS_FOR_THE_OTHER
                && self.said.is_none_or(|at| at.elapsed() >= SAYS_EVERY)
            {
                self.say_waits(&found);
                self.said = Some(Instant::now());
            }
            return Ok(());
        }
        let number = self.lives + 1;
        let folder = self.of.folder(number);
        let program = std::env::current_exe().map_err(|error| format!("this program: {error}"))?;
        // seal-allow: starts this program again as an engine; its options are this program's own
        let mut command = Command::new(program);
        if start == Start::Standby {
            command
                .arg("--standby")
                .arg(copy.join(LOG_FILE))
                .arg(&folder);
        } else {
            std::fs::create_dir(&folder).map_err(|e| format!("the log's folder: {e}"))?;
            command.arg("--serve").arg(folder.join(LOG_FILE));
            let own = own.map(|last| self.of.folder(last).join(LOG_FILE));
            if let Some(old) = self
                .ordered
                .clone()
                .or(own.filter(|_| start == Start::Resume))
            {
                command.arg("--resume").arg(old);
            }
        }
        command.args(&self.of.options);
        // The sender of the life before has had since its end to send what it had.
        self.sender.stop();
        self.unhold();
        let engine = Engine::start(command, number, &self.send)?;
        println!("engine\t{number}\t{start:?}\t{}", engine.child.id());
        (self.lives, self.started, self.said) = (number, Some(Instant::now()), None);
        self.begin = false;
        self.life = Some(Life {
            engine,
            watched: Watched::new(start),
            run: None,
            told_silent: false,
            copy: self.copy,
        });
        Ok(())
    }

    /// What it waits for, what the witness says, and the line that goes past the other engine.
    fn say_waits(&self, found: &Found) {
        println!("{}", waits_for(found));
        if found.record.is_none() {
            return;
        }
        if let Some(witness) = &self.witness {
            println!("{witness}");
        }
        let other = 3 - found.engine;
        println!(
            "to go on without engine {other}, once a person has confirmed that machine {other} is off, \
             type: serve past {other}"
        );
    }

    fn heard(&mut self, number: usize, line: &str) {
        // What a person is to read stands by itself.
        match line.strip_prefix("unheard\t") {
            Some(said) => println!("{said}"),
            None => println!("{number}\t{line}"),
        }
        if line.starts_with("past\t") {
            self.past_answered(line);
        }
        if let Some(witness) = line.strip_prefix("witness\t") {
            self.witness = Some(witness.to_owned());
        }
        if line.starts_with("follows\t") && line.ends_with("\tin step") {
            self.renewal.wait = Duration::ZERO;
        }
        let Some(life) = self
            .life
            .as_mut()
            .filter(|life| life.engine.number == number)
        else {
            return;
        };
        life.run = said_run(line).or(life.run);
        life.watched.line(line, Instant::now());
        if line.starts_with("frame\t") {
            (life.told_silent, self.not_mine) = (false, false);
            // It has served: a restart finds its own log.
            self.ordered = None;
        }
    }

    /// Sees the engine to its end and says it to the voters. Whether the session has ended with it: it
    /// closed well, and not to hand the session over.
    fn ended(&mut self, number: usize) -> Result<bool, String> {
        let of_number = |life: &mut Life| life.engine.number == number;
        let Some(mut life) = self.life.take_if(of_number) else {
            return Ok(false);
        };
        let status = life
            .engine
            .child
            .wait()
            .map_err(|error| error.to_string())?;
        println!("engine\t{number}\tended\t{status}");
        // Only now is it known to be gone.
        self.say_ended(life.run);
        if status.success() && !life.watched.handing {
            return Ok(true);
        }
        self.none_since = Instant::now();
        let Watched { start, served, .. } = life.watched;
        self.not_mine = start == Start::Resume && !served && status.code() == Some(3);
        // It served since its copy began, or as a standby it could not follow it.
        let refused = start == Start::Standby && status.code() == Some(1);
        if (served || refused) && life.copy == self.copy {
            self.new_copy();
        }
        Ok(false)
    }

    /// Says to the witness and to the other engine's seat that the run has ended. Nothing waits for it.
    fn say_ended(&self, run: Option<u64>) {
        let (_, engine, other, witness) = &self.of.seat;
        let Some(word) = ended_word(self.record(), *engine, run) else {
            return;
        };
        for (to, socket) in [("witness", witness), ("engine", other)] {
            let socket = socket.clone();
            std::thread::spawn(move || {
                let answer = tell_ended(&socket, word);
                let answer =
                    answer.map(|a| a.no.map_or("taken".to_owned(), |no| format!("{no:?}")));
                println!("ended\t{to}\t{}", answer.as_deref().unwrap_or("no answer"));
            });
        }
    }

    fn order(&mut self) {
        let record = self.record();
        let serving = self.life.as_ref().is_some_and(|life| life.watched.served);
        match (orders(serving, record, self.of.seat.1), self.life.as_mut()) {
            (Ok(word), Some(life)) => {
                tell(&mut life.engine, word);
                // It hands over and answers on with no frame: that is not a hang.
                life.watched.told_to_hand_over(Instant::now());
            }
            (Err(why), _) => println!("SWITCH REFUSED: {why}"),
            (Ok(_), None) => {}
        }
    }

    fn judge_silence(&mut self) -> Result<(), String> {
        let record = self.record();
        let Some(life) = self.life.as_mut() else {
            return Ok(());
        };
        let (number, now) = (life.engine.number, Instant::now());
        let why = if !life.watched.served && standby_hung(life.watched.followed, now) {
            Some("stands by and says nothing")
        } else {
            life.watched.over(now).then_some("does not end")
        };
        if let Some(why) = why {
            println!("engine\t{number}\t{why}, and is ended");
            (life.watched.followed, life.watched.ending) = (None, None);
            life.engine
                .child
                .kill()
                .map_err(|error| error.to_string())?;
        }
        match hung(life.watched.last, now, record, self.of.seat.1) {
            Silence::None => {}
            Silence::End => {
                println!("engine\t{number}\tis silent and is ended");
                life.watched.last = None;
                life.engine
                    .child
                    .kill()
                    .map_err(|error| error.to_string())?;
            }
            Silence::Leave if !life.told_silent => {
                life.told_silent = true;
                println!("engine\t{number}\tIS SILENT AND SERVES ALONE - END IT OR WAIT");
            }
            Silence::Leave => {}
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn record(engine: u8, alone: bool) -> Option<Record> {
        Some(Record {
            session: [3; 16],
            term: 4,
            engine,
            alone,
        })
    }

    // Derivation: a keeper and a sender of a lost supervisor listen on the sockets after this supervisor
    // began. Starting its own takes both sockets away, so that the left ones end and its own can listen.
    // REQ: OA-REG-140
    #[test]
    fn a_program_of_the_link_is_started_with_its_socket_free() {
        let dir = std::env::temp_dir().join(format!("oa-carrier-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let socket = dir.join("link");
        for (command, listens) in [("keep", "link"), ("send", "link.answers")] {
            let listens = dir.join(listens);
            let _left = std::os::unix::net::UnixListener::bind(&listens).unwrap();
            let mut carrier = Carrier::default();
            carrier.keep(Path::new("/bin/true"), [&dir, &socket], (command, 1));
            assert!(carrier.child.is_some());
            assert!(!listens.exists(), "{command}");
            carrier.stop();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Derivation: engine 1's machine with no engine. ALONE in its own record it resumes at once. Named
    // without ALONE it takes a log of the other if one comes, and resumes only after five seconds with
    // none. Named by nobody, or after `not mine`, it never resumes. Only an empty record begins.
    // REQ: OA-REG-140
    #[test]
    fn what_a_machine_starts_is_said_by_its_record_and_the_logs() {
        let found = |record, own_log, other_log, ms, not_mine| Found {
            record,
            engine: 1,
            begin: false,
            own_log,
            other_log,
            waited: Duration::from_millis(ms),
            not_mine,
            gated: false,
        };
        for (given, due) in [
            (found(record(1, true), true, true, 0, false), Start::Resume),
            (
                found(record(1, true), false, false, 9_000, false),
                Start::Wait,
            ),
            (
                found(record(1, false), true, true, 0, false),
                Start::Standby,
            ),
            (
                found(record(1, false), true, false, 4_999, false),
                Start::Wait,
            ),
            (
                found(record(1, false), true, false, 5_000, false),
                Start::Resume,
            ),
            (
                found(record(1, false), false, false, 5_000, false),
                Start::Wait,
            ),
            (
                found(record(1, false), true, false, 60_000, true),
                Start::Wait,
            ),
            (
                found(record(1, true), true, false, 60_000, true),
                Start::Wait,
            ),
            (found(record(1, true), false, true, 0, false), Start::Wait),
            (
                found(record(2, false), true, false, 60_000, false),
                Start::Wait,
            ),
            (found(record(2, true), true, true, 0, false), Start::Standby),
            (found(None, false, false, 60_000, false), Start::Wait),
            (found(None, false, true, 0, false), Start::Standby),
        ] {
            assert_eq!(starts(&given), due, "{given:?}");
        }
        let begins = |record| Found {
            begin: true,
            ..found(record, false, false, 0, false)
        };
        assert_eq!(starts(&begins(None)), Start::Begin);
        assert_eq!(starts(&begins(record(2, false))), Start::Wait);
    }

    // Derivation: 2.5 s with no frame ends an engine unless its record says that it serves ALONE; ALONE
    // of the other engine is not that.
    // REQ: OA-REG-140
    #[test]
    fn an_engine_that_hangs_is_ended_unless_it_serves_alone() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (record, now, due) in [
            (record(1, false), 2_499, Silence::None),
            (record(1, false), 2_500, Silence::End),
            (record(1, true), 2_500, Silence::Leave),
            (record(2, true), 2_500, Silence::End),
            (None, 2_500, Silence::End),
        ] {
            assert_eq!(
                hung(Some(start), at(now), record, 1),
                due,
                "{record:?} {now}"
            );
        }
        assert_eq!(hung(None, at(60_000), record(1, false), 1), Silence::None);
    }

    // REQ: OA-REG-140
    #[test]
    fn a_standby_that_has_said_where_it_is_and_then_nothing_for_ten_seconds_hangs() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(!standby_hung(Some(start), at(9_999)));
        assert!(standby_hung(Some(start), at(10_000)));
        assert!(!standby_hung(None, at(60_000)));
    }

    // Derivation: made folders. A served life under one half rebuilt, and under a standby's, is gone on
    // with; a newest served one that closed is not, nor is the open one before it.
    // REQ: OA-REG-140
    #[test]
    fn a_restart_goes_on_with_the_newest_life_that_has_come_to_serve() {
        let dir = std::env::temp_dir().join(format!("oa-lives-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let life = |number: usize, marks: &[&str]| {
            let folder = dir.join(number.to_string());
            std::fs::create_dir_all(&folder).unwrap();
            for end in ["", ".000001"].iter().chain(marks) {
                std::fs::write(folder.join(format!("{LOG_FILE}{end}")), "").unwrap();
            }
        };
        life(1, &[".served"]);
        life(2, &[]);
        assert_eq!(gone_on_with(&dir, 2), Some(1), "half rebuilt over it");
        life(3, &[".copy"]);
        assert_eq!(gone_on_with(&dir, 3), Some(1), "a standby over it");
        life(4, &[".served", ".durable"]);
        assert_eq!(gone_on_with(&dir, 4), None, "closed over an open one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ: OA-REG-140
    #[test]
    fn a_link_program_that_ended_by_itself_is_not_started_again_at_once() {
        let started = Some(Instant::now());
        let mut ended = Carrier {
            child: None,
            started,
        };
        ended.stop();
        assert_eq!(ended.started, started);
    }

    // Derivation: an engine that says `stopped`, or is told to hand over, is ended 10 s later whatever
    // frame it still says; a refused order undoes it. A standby that says `taken` is silent from then; a
    // restart is not.
    // REQ: OA-REG-140
    #[test]
    fn an_engine_that_is_ending_and_a_standby_that_took_the_session_are_not_left_to_hang() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for told in [false, true] {
            let mut said = Watched::new(Start::Resume);
            said.line("frame\t1", start);
            if told {
                said.told_to_hand_over(start);
            } else {
                said.line("stopped\tNO YES\t1", start);
            }
            said.line("frame\t2", at(100));
            assert_eq!(said.last, None);
            assert!(!said.over(at(9_999)) && said.over(at(10_000)));
            said.line("SWITCH REFUSED: not in step", at(200));
            said.line("frame\t3", at(300));
            assert_eq!((said.last, said.over(at(60_000))), (Some(at(300)), false));
        }
        for (start_as, silent_from) in [(Start::Standby, Some(start)), (Start::Resume, None)] {
            let mut said = Watched::new(start_as);
            said.line("taken\t1", start);
            assert_eq!((said.served, said.last), (true, silent_from));
        }
    }

    // REQ: OA-REG-140
    #[test]
    fn a_machine_that_serves_alone_with_no_log_says_that_an_operator_is_needed() {
        let found = |record| Found {
            record,
            engine: 1,
            begin: false,
            own_log: false,
            other_log: false,
            waited: Duration::ZERO,
            not_mine: false,
            gated: false,
        };
        assert!(waits_for(&found(record(1, true))).ends_with("an operator is needed"));
        assert!(waits_for(&found(record(2, true))).starts_with("waiting for a log"));
    }

    // Derivation: a machine that was started again may not serve before the other engine has answered, so no
    // restart is begun; a standby is, once a log is there. The wait between new copies doubles from 5 s to
    // 10 minutes, and under a tenth free there is no room.
    // REQ: OA-REG-140, OA-REG-144
    #[test]
    fn a_machine_started_again_waits_and_new_copies_come_ever_slower() {
        let found = |alone, other_log| Found {
            record: record(1, alone),
            engine: 1,
            begin: false,
            own_log: true,
            other_log,
            waited: Duration::from_secs(60),
            not_mine: false,
            gated: true,
        };
        assert_eq!(starts(&found(true, false)), Start::Wait);
        assert_eq!(starts(&found(false, false)), Start::Wait);
        assert_eq!(starts(&found(false, true)), Start::Standby);
        assert!(waits_for(&found(true, false)).ends_with("waiting to hear engine 2"));
        let mut wait = Duration::ZERO;
        let waits: Vec<u64> = (0..9)
            .map(|_| {
                wait = copies_wait(wait);
                wait.as_secs()
            })
            .collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 320, 600, 600]);
        assert!(tenth_free("10 100\n") && !tenth_free("9 100\n") && tenth_free(""));
    }

    // REQ: OA-REG-143
    #[test]
    fn a_run_is_said_to_have_ended_only_with_its_number_and_a_session() {
        assert_eq!(said_run("run\t2\t77"), Some(77));
        assert_eq!(said_run("frame\t2\t77"), None);
        assert_eq!(said_run("run\t2"), None);
        let word = ended_word(record(2, false), 1, Some(77));
        let word = word.map(|w| (w.session, w.engine, w.run));
        assert_eq!(word, Some(([3; 16], 1, 77)));
        assert_eq!(ended_word(record(1, false), 1, None), None);
        assert_eq!(ended_word(None, 1, Some(77)), None);
    }

    // REQ: OA-REG-140
    #[test]
    fn the_order_is_taken_where_the_engine_serves_and_elsewhere_says_where() {
        assert_eq!(orders(true, record(1, false), 1), Ok(HAND_OVER));
        let refused = |record| orders(false, record, 1).err().unwrap_or_default();
        assert_eq!(
            refused(record(2, false)),
            "engine 2 serves: order it at its machine"
        );
        assert!(refused(record(1, false)).contains("at the machine that does"));
        assert!(refused(None).contains("at the machine that does"));
    }
}
