//! The seat of the engine of a served session (OA-REG-144): with `--seat FOLDER,1|2,OTHER_SOCKET,
//! WITNESS_SOCKET` the process makes no frame, takes no entry and takes no successor's name unless its
//! seat says at that moment that it may serve. Shell (B1, B3, B7).

use crate::mirror::Mirror;
use oa_regional_session::commands::read_stamp;
use oa_regional_session::durable_sync::{longest_call, longest_running_call, DiskTry};
use oa_regional_session::standby::{leave_unmarked, mark_served, Seat};
use oa_serve_witness::chair::Chair;
use oa_serve_witness::rule::{generation, order_of, order_time, utc};
use oa_serve_witness::seat::PAST_AFTER;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The status of a process that was not to serve: it had no right to, or lost it.
pub(crate) const NOT_MINE: u8 = 3;
/// How often one that waits for a yes says so.
const SAYS_EVERY: Duration = Duration::from_secs(1);
/// How long an ordered switch is tried for, when the standby is not heard to be in step yet.
const HANDS_OVER_WITHIN: Duration = Duration::from_secs(1);
/// How often a standby says again that the other engine is not heard.
const SAYS_UNHEARD_EVERY: Duration = Duration::from_secs(60);
/// How long an engine that has handed over goes on answering.
const ANSWERS_ON: Duration = Duration::from_secs(2);

/// How often the writer's call on the disk is looked at.
const LOOKS_AT_DISK_EVERY: Duration = Duration::from_millis(20);
/// How long a call of the log on the disk has run when an order to hand over finds the disk stuck.
const STUCK_FOR_AN_ORDER: Duration = Duration::from_secs(1);
/// How long a call of the log on the disk has run when the engine that serves gives up by itself: less
/// than the 2.5 s a hang is waited for, since the other's first picture follows and a switch is to take
/// under 5 s.
const GIVES_UP_AFTER: Duration = Duration::from_millis(2_000);
/// The longest an engine that has given up answers before the other has the session.
const GIVEN_UP_WITHIN: Duration = Duration::from_secs(5);

/// Whether the disk takes nothing, as an order to switch takes it: a call of a log of this process has run
/// [`STUCK_FOR_AN_ORDER`].
pub(crate) fn disk_stuck_for_an_order() -> bool {
    longest_running_call().is_some_and(|ran| ran >= STUCK_FOR_AN_ORDER)
}

/// Tries the disk of `folder` between the writes of its log, while this engine serves and the standby could
/// take its session: only then can [`watch_disk`] act on what a try shows (OA-REG-157).
fn try_disk(chair: Arc<Chair>, folder: &Path) {
    let mut trial = DiskTry::new(folder);
    std::thread::spawn(move || loop {
        let could = chair.hand_over_refused().is_none();
        let wait = if could {
            trial.look()
        } else {
            LOOKS_AT_DISK_EVERY
        };
        std::thread::sleep(wait);
    });
}

/// Watches, for as long as the process runs, the calls its log and the tries in `folder` make on the disk. One that has run
/// [`GIVES_UP_AFTER`] while this engine serves has the engine give its right up
/// and end (OA-REG-157), when the standby could take the session. When it could not the engine stays, and
/// its frames wait for no copy in `held`. An order to hand over that finds the disk stuck, which `ordered`
/// says and takes, is carried out the same way or refused with the engine left as it is.
pub(crate) fn watch_disk(
    chair: Arc<Chair>,
    folder: Option<&Path>,
    held: Option<Arc<Mirror>>,
    ordered: impl Fn() -> bool + Send + 'static,
) {
    if let Some(folder) = folder {
        try_disk(Arc::clone(&chair), folder);
    }
    std::thread::spawn(move || {
        let (mut said, mut most) = (None, Duration::ZERO);
        let mut timed = Instant::now();
        loop {
            if timed.elapsed() >= Duration::from_secs(10) {
                timed = Instant::now();
                let times = oa_regional_session::durable_sync::call_times();
                let _ = writeln!(std::io::stdout(), "calls\ttimes\t{times}");
            }
            std::thread::sleep(LOOKS_AT_DISK_EVERY);
            let longest = longest_call();
            if longest >= most + Duration::from_millis(10) {
                most = longest;
                let longest = longest.as_millis();
                let _ = writeln!(std::io::stdout(), "calls\tlongest {longest} ms");
            }
            // Answered whether it serves or not: `give_up` says why not.
            if disk_stuck_for_an_order() && ordered() {
                let done = chair
                    .give_up()
                    .map(|()| end_given_up(&chair, "SWITCH, DISK STUCK"));
                if let Err(why) = done {
                    let _ = writeln!(std::io::stdout(), "SWITCH REFUSED: {why}");
                }
            }
            let ran = longest_running_call().filter(|ran| *ran >= GIVES_UP_AFTER);
            let stuck = ran.filter(|_| chair.serves());
            let stays = stuck.map(|ran| {
                chair.give_up().map(|()| {
                    let ran = ran.as_millis();
                    let _ = writeln!(std::io::stdout(), "disk\ta call has run {ran} ms");
                    end_given_up(&chair, "DISK STUCK")
                })
            });
            let stays = stays.and_then(Result::err);
            if let Some(held) = &held {
                held.wait_for_none(stays.is_some());
            }
            if stays != said {
                if let Some(why) = stays {
                    let _ = writeln!(
                        std::io::stdout(),
                        "disk\tstuck, and this engine goes on without its log: {why}"
                    );
                }
                said = stays;
            }
        }
    });
}

/// Ends the process of an engine that has given its right up, once the other has the session and has been
/// answered for [`ANSWERS_ON`]. It closes nothing: a close would wait for the disk that takes nothing, and
/// would mark the log as stopped under the standby that goes on with it.
fn end_given_up(chair: &Chair, said: &str) -> ! {
    // Its supervisor then does not take the frames that stop for a hang.
    let at = read_stamp().wall_ms;
    let _ = writeln!(std::io::stdout(), "stopped\t{said}\t{at}");
    let given = Instant::now();
    let mine = || chair.record().is_some_and(|r| r.engine == chair.engine());
    while mine() && given.elapsed() < GIVEN_UP_WITHIN {
        std::thread::sleep(LOOKS_AT_DISK_EVERY);
    }
    std::thread::sleep(ANSWERS_ON);
    std::process::exit(i32::from(NOT_MINE))
}

/// The seat of this process, and what it has been told on its input of a switch.
pub(crate) struct Seated<'a> {
    pub(crate) chair: Arc<Chair>,
    /// An operator has ordered a switch.
    pub(crate) switch: &'a AtomicBool,
    /// It has said that the right is lost.
    said: Arc<AtomicBool>,
    /// Whether the mark that it has come to serve was made, once it was tried.
    marked: OnceLock<bool>,
    /// As a standby, whether it was in step when it last looked.
    in_step: AtomicBool,
    /// When it last said that the other engine is not heard; none while it is.
    said_unheard: Mutex<Option<Instant>>,
}

/// Says once that the right to serve is lost, and when: at that moment, whatever the session is doing.
fn say_stopped(said: &AtomicBool) {
    if !said.swap(true, Ordering::AcqRel) {
        let _ = writeln!(
            std::io::stdout(),
            "stopped\tNO YES\t{}",
            read_stamp().wall_ms
        );
    }
}

/// The folder, engine and two sockets of `--seat`.
pub(crate) fn parts(given: &str) -> Result<(PathBuf, u8, PathBuf, PathBuf), String> {
    let parts: Vec<&str> = given.split(',').collect();
    let [folder, engine, other, witness] = parts[..] else {
        return Err("--seat needs FOLDER,1|2,OTHER_SOCKET,WITNESS_SOCKET".into());
    };
    let engine = engine.parse().map_err(|_| "--seat: an engine is 1 or 2")?;
    Ok((folder.into(), engine, other.into(), witness.into()))
}

/// Takes the seat that `given` says, as `--seat` has it, for a standby or not.
pub(crate) fn open(given: &str, standby: bool) -> Result<Arc<Chair>, String> {
    let (folder, engine, other, witness) = parts(given)?;
    let open = if standby {
        Chair::open_standby
    } else {
        Chair::open
    };
    let chair = open(&folder, engine, &other, &witness)?;
    // What its supervisor sends to the voters when this run has ended (OA-REG-143).
    let _ = writeln!(std::io::stdout(), "run\t{engine}\t{}", chair.run());
    Ok(chair)
}

/// The answer to the supervisor's words of an order past the rule (OA-REG-144), `check LOG` for what an
/// order would meet and `go LOG` to give it: `LOG` is the time of the newest thing in the log it goes on
/// with, in seconds since 1970. `chair` is none while this program is still taking its seat.
pub(crate) fn past(chair: Option<&Chair>, words: &str) -> Option<String> {
    let (verb, log) = words.split_once(' ')?;
    let log = log.parse().ok()?;
    let Some(chair) = chair else {
        return Some(format!(
            "past\t{verb}\tno\tthe seat is not open yet: order it again"
        ));
    };
    let wall = u64::try_from(read_stamp().wall_ms / 1_000).unwrap_or(0);
    let done = match verb {
        "check" => chair.past_refused(wall, log),
        // Asked again: another program may hold the seat by now, and it has to have listened too.
        "go" => (chair.past_refused(wall, log)).and_then(|()| chair.order_past(wall, log)),
        _ => return None,
    };
    let heard = chair.other_heard();
    let heard = heard.map_or_else(|| "-".to_owned(), |ago| ago.as_secs().to_string());
    Some(match done {
        Ok(()) => format!("past\t{verb}\tok\t{heard}"),
        Err(why) => format!("past\t{verb}\tno\t{why}"),
    })
}

/// What a standby has to say of the other engine.
#[derive(Debug, PartialEq, Eq)]
enum Unheard {
    Held,
    Heard,
}

/// What is due, `said` after it was last said that the other is not heard, none while it is, with the
/// other not heard for `silent` and something (`held`) keeping this standby from the session.
fn due(said: Option<Duration>, silent: Duration, held: bool) -> Option<Unheard> {
    if silent < PAST_AFTER {
        said.map(|_| Unheard::Heard)
    } else {
        let again = said.is_none_or(|ago| ago >= SAYS_UNHEARD_EVERY);
        (held && again).then_some(Unheard::Held)
    }
}

/// What a seat says of the witness, which ends no gate.
fn witness_says(chair: &Chair) -> String {
    let mine = chair.record().map_or(0, |r| generation(r.term));
    match chair.witness_says() {
        None => "the witness cannot be reached".to_owned(),
        Some(Some(r)) if generation(r.term) > mine => {
            let at = order_time(r.term).unwrap_or(0);
            format!("the witness knows of the order of {}", utc(at))
        }
        Some(_) => "the witness knows of no order".to_owned(),
    }
}

/// The line of a standby that hears nothing of engine `other` and goes on by no rule of its own.
fn unheard_line(other: u8, silent: Duration, why: &str, witness: &str) -> String {
    format!(
        "unheard\tengine {other} has not been heard for {} s. Nobody takes over by itself: {why}. \
         Of the witness: {witness}. To go on without engine {other}, once a person has confirmed that \
         machine {other} is off, type: serve past {other}",
        silent.as_secs()
    )
}

/// Holds the seat that `given` says for a machine whose supervisor runs no engine on it, until `over` says
/// that the input is closed: says what the witness says, when that changes.
pub(crate) fn hold(
    given: &str,
    chair: &OnceLock<Arc<Chair>>,
    over: &dyn Fn() -> bool,
) -> Result<(), String> {
    let (folder, engine, other, witness) = parts(given)?;
    let held = Chair::open_idle(&folder, engine, &other, &witness)?;
    let _ = chair.set(Arc::clone(&held));
    let mut said = String::new();
    // Not before the witness has had time to answer.
    let mut due = Instant::now() + SAYS_EVERY;
    while !over() {
        std::thread::sleep(SAYS_EVERY / 20);
        if Instant::now() < due {
            continue;
        }
        let says = format!("witness\t{}", witness_says(&held));
        if says != said && writeln!(std::io::stdout(), "{says}").is_ok() {
            said = says;
        }
        due = Instant::now() + SAYS_EVERY / 4;
    }
    Ok(())
}

/// Says on the error stream, once a second, that no yes has come.
struct Waiting(Instant);

impl Waiting {
    fn look(&mut self) {
        if self.0.elapsed() >= SAYS_EVERY {
            eprintln!(
                "regional-scale-load: seat: waiting for a yes of the other engine or the witness"
            );
            self.0 = Instant::now();
        }
    }
}

impl<'a> Seated<'a> {
    pub(crate) fn new(chair: Arc<Chair>, switch: &'a AtomicBool) -> Self {
        Self {
            chair,
            switch,
            said: Arc::default(),
            marked: OnceLock::new(),
            in_step: AtomicBool::new(false),
            said_unheard: Mutex::new(None),
        }
    }

    /// As a standby that will not take the session by itself, says so and what a person types, from
    /// [`PAST_AFTER`] after the other engine was last heard and then once a minute, and that it is heard
    /// again.
    fn say_unheard(&self) {
        let (silent, why) = self.chair.unheard();
        let Ok(mut said) = self.said_unheard.lock() else {
            return;
        };
        let other = 3 - self.chair.engine();
        let line = match (due(said.map(|at| at.elapsed()), silent, why.is_some()), why) {
            (Some(Unheard::Heard), _) => {
                *said = None;
                format!("unheard\tengine {other} is heard again")
            }
            (Some(Unheard::Held), Some(why)) => {
                *said = Some(Instant::now());
                unheard_line(other, silent, why, &witness_says(&self.chair))
            }
            _ => return,
        };
        let _ = writeln!(std::io::stdout(), "{line}");
    }

    /// Whether, as a standby, it was in step when it last looked.
    pub(crate) fn in_step(&self) -> bool {
        self.in_step.load(Ordering::Acquire)
    }

    /// Marks the log `log` of this process as one that has come to serve, once. An engine that cannot does
    /// not serve, and its log is not marked closed.
    pub(crate) fn comes_to_serve(&self, log: &Path) -> bool {
        *self.marked.get_or_init(|| {
            let made = mark_served(log);
            if let Err(error) = &made {
                eprintln!("regional-scale-load: seat: {}: {error}", log.display());
                leave_unmarked();
            }
            made.is_ok()
        })
    }

    /// Whether it did not serve because that mark could not be made.
    pub(crate) fn unmarked(&self) -> bool {
        self.marked.get() == Some(&false)
    }

    /// Runs `close` and says `stopped` at the moment the right to serve is lost. From then on the logs
    /// of this process are not marked closed.
    pub(crate) fn when_lost(&self, close: impl FnOnce() + Send + 'static) {
        let (said, chair) = (Arc::clone(&self.said), Arc::downgrade(&self.chair));
        self.chair.when_lost(move || {
            leave_unmarked();
            close();
            // One that gave its right up has said why itself.
            if !chair.upgrade().is_some_and(|chair| chair.gave_up()) {
                say_stopped(&said);
            }
        });
    }

    /// Whether it had the right to serve and lost it, which it has then said.
    pub(crate) fn lost(&self) -> bool {
        let lost = self.chair.lost_it();
        if lost {
            leave_unmarked();
            say_stopped(&self.said);
        }
        lost
    }

    /// Whether it may serve at this moment. For an engine that has given its right up it does not answer:
    /// the serving thread then waits here, and closes nothing, until [`end_given_up`] ends the process.
    pub(crate) fn may_serve(&self) -> bool {
        self.chair.serves() || {
            while self.chair.gave_up() {
                std::thread::park();
            }
            self.lost();
            false
        }
    }

    /// Begins a session: asks the witness to take it and waits until this engine may serve.
    pub(crate) fn begin(&self) -> Result<(), String> {
        self.chair.begin()?;
        let mut waiting = Waiting(Instant::now());
        while !self.chair.wait_mine(SAYS_EVERY / 10)? {
            waiting.look();
        }
        Ok(())
    }

    /// Waits, for an engine that is started again, until it may serve. The term when the other serves.
    pub(crate) fn again(&self) -> Result<Option<u64>, String> {
        if self.chair.record().is_none() {
            return Err("seat: it has no record, so nothing says whose the session is".into());
        }
        let mut waiting = Waiting(Instant::now());
        loop {
            if self.may_serve() {
                return Ok(None);
            }
            if let Some(term) = self.chair.others_term() {
                return Ok(Some(term));
            }
            if self.chair.lost_it() {
                return Err("seat: the right to serve was lost before it was used".into());
            }
            self.chair.wait_mine(SAYS_EVERY / 50)?;
            waiting.look();
        }
    }

    /// An ordered switch of the engine that serves: hands the session over and goes on answering for the
    /// standby to hear of it. Without that the standby takes it through the witness.
    pub(crate) fn hand_over(&self) {
        let asked = Instant::now();
        while !self.chair.hand_over() {
            if asked.elapsed() >= HANDS_OVER_WITHIN {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(ANSWERS_ON);
    }
}

impl Seat for Seated<'_> {
    fn follows(&self, in_step: bool) {
        if self.switch.load(Ordering::Acquire) {
            self.chair.order();
        }
        self.in_step.store(in_step, Ordering::Release);
        self.chair.set_ready(in_step);
        self.say_unheard();
    }

    fn ordered(&self) {
        self.chair.order();
    }

    fn mine(&self) -> Result<bool, String> {
        self.chair.wait_mine(Duration::ZERO)?;
        Ok(self.may_serve())
    }

    fn past_the_rule(&self, record: &mut dyn FnMut(u8, u64) -> bool) {
        let Some(term) = self.chair.record().map(|r| r.term) else {
            return;
        };
        let Some((past, at)) = order_of(term) else {
            return;
        };
        if self.chair.order_on_record() == generation(term) || !record(past, at) {
            return;
        }
        if let Err(why) = self.chair.put_order_on_record(generation(term)) {
            eprintln!("regional-scale-load: seat: {why}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use oa_serve_witness::folder::Folder;
    use oa_serve_witness::rule::Record;

    // Derivation: said from 5 s on where the standby is held back, then once a minute; over once the other
    // is heard, and nothing where nothing was said.
    // REQ: OA-REG-144
    #[test]
    fn an_engine_not_heard_is_said_from_five_seconds_then_each_minute_and_that_it_is_back() {
        let s = Duration::from_secs;
        for (said, silent, held, is) in [
            (None, 4, true, None),
            (None, 5, true, Some(Unheard::Held)),
            (None, 500, false, None),
            (Some(59), 64, true, None),
            (Some(60), 65, true, Some(Unheard::Held)),
            (Some(1), 0, true, Some(Unheard::Heard)),
            (None, 0, true, None),
        ] {
            assert_eq!(due(said.map(s), s(silent), held), is, "{said:?} {silent}");
        }
        let line = unheard_line(1, s(7), "it serves ALONE", "the witness cannot be reached");
        assert!(line.contains("engine 1 has not been heard for 7 s"));
        assert!(line.ends_with("type: serve past 1"));
    }

    // Derivation: a seat opened just now has not listened for the other engine. The second word of an order
    // is refused there, as the first is, and writes nothing.
    // REQ: OA-REG-144
    #[test]
    fn a_seat_that_has_not_listened_long_enough_takes_no_order_at_the_second_word() {
        let dir = std::env::temp_dir().join(format!("oa-seat-past-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (folder, _) = Folder::open(&dir).unwrap();
        let record = Record {
            session: [7; 16],
            term: 3,
            engine: 1,
            alone: true,
        };
        folder.write(&record).unwrap();
        drop(folder);
        // A program another test starts at this moment holds the folder's lock too, until it runs.
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let chair = loop {
            match Chair::open_idle(&dir, 2, &dir.join("no-engine"), &dir.join("no-witness")) {
                Err(why) if why.contains("holds this folder") => {
                    assert!(std::time::Instant::now() < until, "{why}");
                    std::thread::sleep(Duration::from_millis(5));
                }
                opened => break opened.unwrap(),
            }
        };
        for word in ["check 0", "go 0"] {
            let said = past(Some(&chair), word).unwrap();
            assert!(said.contains("has not listened"), "{said}");
        }
        assert_eq!(chair.record(), Some(record));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
