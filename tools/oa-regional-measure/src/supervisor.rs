//! Keeps a session served on one machine: one engine that serves, one that stands by, and after a switch
//! a new one that stands by for the next (OA-REG-140). Shell (B1, B3, B7).
//!
//! `--supervise DIR` starts both ([`crate::serving`]), holds their processes and reads what they say. An
//! engine that is gone needs nothing from it: the standby goes on by itself. An engine that hangs keeps
//! its log, so it is ended here, by its process and only when a standby in step is there to go on. When
//! this program is gone both engines go on.
//!
//! On a folder that holds a session that was not closed, as one whose machine lost its power, the first
//! engine goes on with it from the newest log of the succession (OA-REG-109). An engine of it that is
//! still there has the log, and the start is refused.
//!
//! What it says: `engine`, the number, `serves` or `stands by` and the process; each line of an engine
//! after its number; and what it does. It takes the word `switch`, an operator's order.

use crate::serving::{NO_STANDBY, STANDBY};
use oa_regional_session::input_log_file::durable_path;
use oa_regional_session::log_lock::went_on_to;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// How long an engine that serves may say no frame before it is taken to hang.
pub(crate) const SILENT: Duration = Duration::from_millis(2_500);
/// The time from one cutoff to the next: a standby that is older than this may hang as well.
const CUTOFF: Duration = Duration::from_secs(1);
/// How long an ordered switch waits for the standby to be in step before it is refused.
const ORDER_WAIT: Duration = Duration::from_secs(3);
/// The shortest time from one start of a standby to the next, so that one that cannot run is not started
/// again and again.
pub(crate) const START_AGAIN: Duration = Duration::from_secs(5);
/// How long the engine that serves may have no standby in step before it is said. To join a session takes
/// time: 13 to 32 s were measured for one of five minutes.
pub(crate) const UNCOVERED: Duration = Duration::from_secs(60);
/// How often the times are looked at.
pub(crate) const LOOK: Duration = Duration::from_millis(20);

/// The newest line of an engine: the receipt second it has, and when it said so.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sight {
    pub(crate) second: i64,
    pub(crate) at: Instant,
}

/// Whether a standby last seen at `standby` can go on from an engine last seen at `live`.
fn in_step(live: Sight, standby: Option<Sight>, now: Instant) -> bool {
    standby.is_some_and(|standby| {
        standby.second >= live.second && now.duration_since(standby.at) <= CUTOFF
    })
}

/// What the silence of the engine that serves calls for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// It is not silent, or it has made no frame yet.
    None,
    /// It hangs, and the standby is in step: it is ended.
    End,
    /// It hangs and nothing can go on from it: it may yet come back, and the operator decides.
    Leave,
}

fn silence(live: Option<Sight>, standby: Option<Sight>, now: Instant) -> Silence {
    match live {
        Some(live) if now.duration_since(live.at) >= SILENT => {
            if in_step(live, standby, now) {
                Silence::End
            } else {
                Silence::Leave
            }
        }
        _ => Silence::None,
    }
}

/// What reaches the supervisor.
pub(crate) enum Event {
    /// A line of the engine of this number.
    Line(usize, String),
    /// The engine has closed its output: it is ending.
    Ended(usize),
    /// An operator orders the switch.
    Order,
    /// An operator orders that the engine here serve past the rule of OA-REG-143, and names the engine it
    /// goes past. Only the supervisor of one of two machines takes it.
    Past(u8),
    /// An operator closes the session. Only the supervisor of one of two machines takes it.
    Close,
}

/// What an engine is started for, with the number of the engine whose log it goes on from.
#[derive(Clone, Copy, Debug)]
enum Of {
    /// A new session.
    New,
    /// To serve a session whose engines are gone.
    Again(usize),
    /// To stand by for the engine that serves.
    Standby(usize),
}

/// An engine it started. Dropping it does not end the process.
pub(crate) struct Engine {
    pub(crate) number: usize,
    pub(crate) child: Child,
    pub(crate) last: Option<Sight>,
}

impl Engine {
    /// Starts `command` as engine `number`: its input is held for [`tell`], and its lines and the end of
    /// its output come to `events`.
    pub(crate) fn start(
        mut command: Command,
        number: usize,
        events: &Sender<Event>,
    ) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("start engine {number}: {error}"))?;
        let said = child.stdout.take().ok_or("an engine with no output")?;
        let events = events.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(said).lines().map_while(Result::ok) {
                if events.send(Event::Line(number, line)).is_err() {
                    return;
                }
            }
            let _ = events.send(Event::Ended(number));
        });
        Ok(Self {
            number,
            child,
            last: None,
        })
    }
}

/// Listens for an operator's `switch` on the input of this program, on a thread of its own.
pub(crate) fn hear_orders(orders: Sender<Event>) {
    std::thread::spawn(move || {
        // seal-allow: the words of whoever started this program, on its own input; no file
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let event = match line.trim() {
                "switch" => Event::Order,
                "close" => Event::Close,
                "serve past 1" => Event::Past(1),
                "serve past 2" => Event::Past(2),
                _ => continue,
            };
            if orders.send(event).is_err() {
                return;
            }
        }
    });
}

/// The highest number that names something in `dir`; 0 for none.
pub(crate) fn highest_number(dir: &Path) -> Result<usize, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut highest = 0;
    // seal-allow: the names in a folder this program keeps; nothing in them is read
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        let number = name.to_str().and_then(|name| name.parse().ok());
        highest = highest.max(number.unwrap_or(0));
    }
    Ok(highest)
}

/// What the engines are started with.
pub struct Supervised<'a> {
    pub dir: &'a Path,
    /// The options both engines take: the feed and the load.
    pub options: Vec<String>,
}

impl Supervised<'_> {
    fn log(&self, number: usize) -> PathBuf {
        self.folder(number)
            .join(oa_regional_session::standby::LOG_FILE)
    }

    fn folder(&self, number: usize) -> PathBuf {
        self.dir.join(number.to_string())
    }

    /// The number of the newest log of the session in the folder: the first one's successors followed
    /// to the end. None for a folder that holds no session.
    fn newest(&self) -> Result<Option<usize>, String> {
        if !self.log(0).is_file() {
            return Ok(None);
        }
        let mut number = 0;
        while let Some(next) = went_on_to(&self.log(number))? {
            // By the folder's name alone: the path was written as some other program saw it.
            let folder = Path::new(&next).parent().and_then(Path::file_name);
            let after = folder.and_then(|name| name.to_str()?.parse().ok());
            number = after.filter(|after| *after > number).ok_or_else(|| {
                let log = self.log(number);
                format!("{}: the session went on in {next}", log.display())
            })?;
        }
        Ok(Some(number))
    }

    /// Makes the folder for a new session, or finds in it the session to go on with.
    fn open(&self) -> Result<(usize, Of), String> {
        let failed = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        let made = std::fs::create_dir(self.dir);
        let Err(why) = made else {
            return Ok((0, Of::New));
        };
        if why.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(failed(why));
        }
        let Some(last) = self.newest()? else {
            return Err(failed(why));
        };
        let log = self.log(last);
        if durable_path(&log).exists() {
            return Err(format!("{}: the session was closed", log.display()));
        }
        // Past every folder there is: an engine that did not come to serve has left one too.
        let highest = highest_number(self.dir)?.max(last);
        Ok((highest + 1, Of::Again(last)))
    }

    /// Starts engine `number` for `of`.
    fn start(&self, number: usize, of: Of, events: &Sender<Event>) -> Result<Engine, String> {
        let program = std::env::current_exe().map_err(|error| format!("this program: {error}"))?;
        // seal-allow: starts this program again as an engine; its options are this program's own
        let mut command = Command::new(program);
        if let Of::Standby(live) = of {
            command.arg("--standby").arg(self.log(live));
            command.arg(self.folder(number));
        } else {
            let folder = self.folder(number);
            std::fs::create_dir(folder).map_err(|e| format!("the log's folder: {e}"))?;
            command.arg("--serve").arg(self.log(number));
            if let Of::Again(last) = of {
                command.arg("--resume").arg(self.log(last));
            }
        }
        command.args(&self.options);
        let engine = Engine::start(command, number, events)?;
        let role = if let Of::Standby(_) = of {
            "stands by"
        } else {
            "serves"
        };
        println!("engine\t{number}\t{role}\t{}", engine.child.id());
        Ok(engine)
    }

    /// Runs the session until its feed ends, or until it has no engine left.
    pub fn run(&self) -> Result<ExitCode, String> {
        let (first, of) = self.open()?;
        let (send, events) = channel();
        hear_orders(send.clone());
        let live = self.start(first, of, &send)?;
        let mut kept = Kept {
            of: self,
            send,
            live: Some(live),
            standby: None,
            started: Instant::now(),
            standbys: 0,
            next: first + 1,
            order: None,
            stuck: None,
            told_silent: false,
            covered: Instant::now(),
            told_cover: None,
        };
        kept.until_the_end(&events)
    }
}

/// The two engines as they are now.
struct Kept<'a> {
    of: &'a Supervised<'a>,
    send: Sender<Event>,
    /// The engine that serves; none from its end to the first frame of the next.
    live: Option<Engine>,
    standby: Option<Engine>,
    /// When the last standby was started, and the number of the next.
    started: Instant,
    standbys: usize,
    next: usize,
    /// When an operator ordered a switch that has not begun.
    order: Option<Instant>,
    /// The engine that last said its disk takes nothing, and has not said since that it takes again.
    stuck: Option<usize>,
    told_silent: bool,
    /// When the engine that serves last had a standby in step, or began to serve, and what it was last
    /// told of it.
    covered: Instant,
    told_cover: Option<bool>,
}

/// Says one word to an engine. One that is gone does not hear it, and its end is seen by itself.
pub(crate) fn tell(engine: &mut Engine, word: &str) {
    if let Some(input) = engine.child.stdin.as_mut() {
        let _ = writeln!(input, "{word}");
    }
}

impl Kept<'_> {
    fn until_the_end(&mut self, events: &Receiver<Event>) -> Result<ExitCode, String> {
        loop {
            match events.recv_timeout(LOOK) {
                Ok(Event::Line(number, line)) => self.heard(number, &line),
                Ok(Event::Ended(number)) => {
                    if let Some(code) = self.ended(number)? {
                        return Ok(code);
                    }
                }
                Ok(Event::Order) => self.order = Some(Instant::now()),
                Ok(Event::Close | Event::Past(_)) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("no engine is heard".into()),
            }
            self.start_standby()?;
            let now = Instant::now();
            self.judge_silence(now)?;
            self.judge_order(now);
            self.judge_cover(now);
        }
    }

    fn heard(&mut self, number: usize, line: &str) {
        println!("{number}\t{line}");
        let mut cells = line.split('\t');
        let word = cells.next();
        if word == Some("disk") {
            let stuck = (cells.next() == Some("stuck")).then_some(number);
            if stuck.is_some() || self.stuck == Some(number) {
                self.stuck = stuck;
            }
            return;
        }
        let second = match word {
            Some("frame") => cells.nth(1),
            Some("follows") => cells.next(),
            _ => return,
        };
        let Some(second) = second.and_then(|text| text.parse().ok()) else {
            return;
        };
        let at = Instant::now();
        let sight = Some(Sight { second, at });
        if let Some(live) = self.live.as_mut().filter(|live| live.number == number) {
            // One gone on with from a log is long in coming to its first frame.
            if live.last.is_none() {
                (self.covered, self.told_cover) = (at, None);
            }
            live.last = sight;
            self.told_silent = false;
        } else if let Some(mut standby) = self.standby.take_if(|standby| standby.number == number) {
            standby.last = sight;
            // Its first frame says that it serves. The lock says that the one before it is gone.
            if word == Some("frame") {
                println!("engine\t{number}\tserves\t{}", standby.child.id());
                (self.covered, self.told_cover) = (at, None);
                if let Some(mut old) = self.live.replace(standby) {
                    let _ = old.child.wait();
                }
            } else {
                let ordered = cells.next() == Some("ordered");
                self.standby = Some(standby);
                // The standby has the order before the session is closed, or the session would be over.
                if let Some(live) = self.live.as_mut().filter(|_| ordered) {
                    tell(live, "close");
                }
            }
        }
    }

    /// Sees an engine to its end. Gives the program's own result when no engine is left.
    fn ended(&mut self, number: usize) -> Result<Option<ExitCode>, String> {
        let of_number = |engine: &mut Engine| engine.number == number;
        if let Some(mut live) = self.live.take_if(of_number) {
            let status = live.child.wait().map_err(|error| error.to_string())?;
            println!("engine\t{number}\tended\t{status}");
            if self.standby.is_none() {
                println!("the session has no engine");
                return Ok(Some(ExitCode::from(u8::from(!status.success()))));
            }
        } else if let Some(mut standby) = self.standby.take_if(of_number) {
            let status = standby.child.wait().map_err(|error| error.to_string())?;
            println!("engine\t{number}\tended\t{status}");
            // A session that was closed ends its standby, which did not go on. One whose engine was lost
            // has none left when the standby could not.
            if self.live.is_none() {
                if !status.success() {
                    println!("the session has no engine");
                }
                return Ok(Some(ExitCode::from(u8::from(!status.success()))));
            }
        }
        Ok(None)
    }

    /// Starts a standby for an engine that has made a frame, so that its log is there to follow.
    fn start_standby(&mut self) -> Result<(), String> {
        let serving = self.live.as_ref().is_some_and(|live| live.last.is_some());
        let again = self.standbys > 0 && self.started.elapsed() < START_AGAIN;
        if !serving || self.standby.is_some() || again {
            return Ok(());
        }
        self.started = Instant::now();
        let Some(live) = self.live.as_ref().map(|live| live.number) else {
            return Ok(());
        };
        self.standby = Some(self.of.start(self.next, Of::Standby(live), &self.send)?);
        self.standbys += 1;
        self.next += 1;
        Ok(())
    }

    fn judge_silence(&mut self, now: Instant) -> Result<(), String> {
        let standby = self.standby.as_ref().and_then(|standby| standby.last);
        let Some(live) = self.live.as_mut() else {
            return Ok(());
        };
        match silence(live.last, standby, now) {
            Silence::None => {}
            Silence::End => {
                println!("engine\t{}\tis silent and is ended", live.number);
                live.last = None;
                live.child.kill().map_err(|error| error.to_string())?;
            }
            Silence::Leave if !self.told_silent => {
                self.told_silent = true;
                println!(
                    "engine\t{}\tIS SILENT AND NO STANDBY IS IN STEP - END IT OR WAIT",
                    live.number
                );
            }
            Silence::Leave => {}
        }
        Ok(())
    }

    /// Tells the engine that serves when it has a standby in step, and when it has had none for long.
    fn judge_cover(&mut self, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let standby = self.standby.as_ref().and_then(|standby| standby.last);
        if live.last.is_some_and(|live| in_step(live, standby, now)) {
            self.covered = now;
        }
        let covered = match now.duration_since(self.covered) {
            Duration::ZERO => true,
            time if time >= UNCOVERED => false,
            _ => return,
        };
        if self.told_cover != Some(covered) {
            self.told_cover = Some(covered);
            tell(live, if covered { STANDBY } else { NO_STANDBY });
        }
    }

    fn judge_order(&mut self, now: Instant) {
        let Some(ordered) = self.order else {
            return;
        };
        // Refused before anything is told: both engines of this machine log on the one disk, so a switch
        // would leave none.
        if self
            .live
            .as_ref()
            .is_some_and(|live| self.stuck == Some(live.number))
        {
            println!("SWITCH REFUSED: the disk of this machine takes nothing");
            self.order = None;
            return;
        }
        let live = self.live.as_ref().and_then(|live| live.last);
        let standby = self.standby.as_mut();
        match (live, standby) {
            (Some(live), Some(standby)) if in_step(live, standby.last, now) => {
                tell(standby, "switch");
                self.order = None;
            }
            _ if now.duration_since(ordered) >= ORDER_WAIT => {
                println!("SWITCH REFUSED: no standby is in step");
                self.order = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: the last frame of the engine that serves, second 100, is 2.4 s old, then 2.5 s. Only
    // then is it ended, and only when the standby has second 100 and said so in the last second. One that
    // has 99, is itself silent, or is not there leaves it to the operator, however long it takes. An
    // engine that has made no frame is starting, not silent.
    // REQ: OA-REG-140
    #[test]
    fn a_silent_engine_is_ended_only_when_a_standby_in_step_can_go_on() {
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let sight = |second, at| Some(Sight { second, at: ms(at) });
        let live = sight(100, 0);
        for (standby, now, due) in [
            (sight(100, 2_000), 2_400, Silence::None),
            (sight(100, 2_000), 2_500, Silence::End),
            (sight(100, 2_000), 3_000, Silence::End),
            (sight(100, 2_000), 3_001, Silence::Leave),
            (sight(99, 2_000), 2_500, Silence::Leave),
            (None, 60_000, Silence::Leave),
        ] {
            assert_eq!(silence(live, standby, ms(now)), due, "{standby:?} {now}");
        }
        assert_eq!(silence(None, sight(100, 0), ms(60_000)), Silence::None);
    }
}
