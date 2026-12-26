//! The seat of the engine of a served session (OA-REG-144): with `--seat FOLDER,1|2,OTHER_SOCKET,
//! WITNESS_SOCKET` the process makes no frame, takes no entry and takes no successor's name unless its
//! seat says at that moment that it may serve. Shell (B1, B3, B7).

use oa_regional_session::commands::read_stamp;
use oa_regional_session::standby::{leave_unmarked, mark_served, Seat};
use oa_serve_witness::chair::Chair;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The status of a process that was not to serve: it had no right to, or lost it.
pub(crate) const NOT_MINE: u8 = 3;
/// How often one that waits for a yes says so.
const SAYS_EVERY: Duration = Duration::from_secs(1);
/// How long an ordered switch is tried for, when the standby is not heard to be in step yet.
const HANDS_OVER_WITHIN: Duration = Duration::from_secs(1);
/// How long an engine that has handed over goes on answering.
const ANSWERS_ON: Duration = Duration::from_secs(2);

/// The seat of this process, and what it has been told on its input of a switch.
pub(crate) struct Seated<'a> {
    pub(crate) chair: Arc<Chair>,
    /// An operator has ordered a switch.
    pub(crate) switch: &'a AtomicBool,
    /// It has said that the right is lost.
    said: Arc<AtomicBool>,
    /// Whether the mark that it has come to serve was made, once it was tried.
    marked: OnceLock<bool>,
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
        }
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
        let said = Arc::clone(&self.said);
        self.chair.when_lost(move || {
            leave_unmarked();
            close();
            say_stopped(&said);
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

    /// Whether it may serve at this moment.
    pub(crate) fn may_serve(&self) -> bool {
        self.chair.serves() || {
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
        self.chair.set_ready(in_step);
    }

    fn ordered(&self) {
        self.chair.order();
    }

    fn mine(&self) -> Result<bool, String> {
        self.chair.wait_mine(Duration::ZERO)?;
        Ok(self.may_serve())
    }
}
