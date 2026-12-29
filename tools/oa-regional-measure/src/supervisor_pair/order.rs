//! An operator's order that the engine of this machine serve past the rule of OA-REG-143, typed
//! `serve past N` at its supervisor when engine N's machine is off (OA-REG-144): said first, done when
//! typed again. The program that holds the seat gives it; this finds the log to go on with.

use super::{holds_log, Machine, Start};
use crate::supervisor::tell;
use oa_regional_session::input_log_file::durable_path;
use oa_regional_session::input_log_newest::{last_cutoff, Newest};
use oa_regional_session::log_lock::mark_gone;
use oa_regional_session::log_stop::stop_path;
use oa_regional_session::standby::{ordered_path, LOG_FILE};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long after its first line an order is done by the same line.
const AGAIN_WITHIN: Duration = Duration::from_secs(60);

/// An order that was typed once, or is being given.
pub(super) struct Past {
    /// The log to go on with, and the newest cutoff it holds.
    log: PathBuf,
    newest: Option<Newest>,
    /// When the seat answered that it would not be refused.
    may: Option<Instant>,
}

/// Whether the first line of an order, answered `ago`, still makes the same line do it.
fn still_counts(ago: Duration) -> bool {
    ago < AGAIN_WITHIN
}

/// The newest cutoff's time in seconds since 1970; 0 for none.
fn seconds(newest: Option<Newest>) -> u64 {
    newest.map_or(0, |n| u64::try_from(n.wall_ms / 1_000).unwrap_or(0))
}

/// What the first line of an order says: nothing more than is known. `heard` is how many seconds ago
/// engine `past`'s seat was last heard here, `-` for not since it was opened.
pub fn would(engine: u8, past: u8, log: &str, reaches: u64, heard: &str) -> String {
    let reaches = match reaches {
        0 => "It holds no cutoff".to_owned(),
        at => {
            let at = oa_serve_witness::rule::utc(at);
            format!("What engine {past} confirmed after {at} is not here")
        }
    };
    let heard = match heard {
        "-" => format!("Engine {past}'s seat has not been heard since this seat was opened"),
        ago => format!("Engine {past}'s seat was last heard {ago} s ago"),
    };
    format!(
        "ORDER, nothing done yet: engine {engine} would serve past engine {past} and go on with {log}. \
         {reaches}. {heard}. Once a person has confirmed that machine {past} is off, type serve past {past} \
         again within 60 s."
    )
}

/// Why `serve past {past}` is not taken at the machine of `engine`, before any seat or log is asked.
pub fn refused(engine: u8, past: u8, serving: bool) -> Option<String> {
    let other = 3 - engine;
    if past != other {
        Some(format!(
            "this machine is engine {engine}: the order names the machine it goes past, serve past {other}"
        ))
    } else {
        serving.then(|| "this engine serves".to_owned())
    }
}

impl Machine<'_> {
    /// Takes the line `serve past {past}`.
    pub(super) fn order_past(&mut self, past: u8) {
        println!("order\ttyped\tserve past {past}");
        let serving = self.life.as_ref().is_some_and(|life| life.watched.served);
        if let Some(why) = refused(self.of.seat.1, past, serving) {
            println!("ORDER REFUSED: {why}");
            return;
        }
        let again = self
            .past
            .take()
            .filter(|p| p.may.is_some_and(|at| still_counts(at.elapsed())));
        let given = again.is_some();
        let found = match again {
            Some(past) => Some(past),
            None => self.log_to_go_on_with().map(|(log, newest)| Past {
                log,
                newest,
                may: None,
            }),
        };
        let Some(found) = found else {
            println!("ORDER REFUSED: there is no log here to go on with");
            return;
        };
        let verb = if given { "go" } else { "check" };
        let line = format!("past {verb} {}", seconds(found.newest));
        let life = self.life.as_mut().map(|life| &mut life.engine);
        match life.or(self.holder.as_mut()) {
            Some(seat) => {
                println!("order\tasks the seat\t{}\t{line}", seat.child.id());
                tell(seat, &line);
                self.past = Some(found);
            }
            None => println!("ORDER REFUSED: the seat is not held at this moment: order it again"),
        }
    }

    /// Whether the engine here is a standby that has come to follow a log.
    fn follows_a_log(&self) -> Option<usize> {
        let life = self.life.as_ref()?;
        let follows = life.watched.start == Start::Standby && life.watched.followed.is_some();
        follows.then_some(life.copy)
    }

    /// The log a standby here follows, or else the one here that reaches furthest in the session: that of
    /// the newest life that has served, or a copy of the other's.
    fn log_to_go_on_with(&self) -> Option<(PathBuf, Option<Newest>)> {
        let newest = |log: PathBuf| {
            let found = last_cutoff(&log).map_err(|why| println!("not gone on with: {why}"));
            found.ok().map(|newest| (log, newest))
        };
        if let Some(copy) = self.follows_a_log() {
            return newest(self.of.copy(copy).join(LOG_FILE));
        }
        let own = super::gone_on_with(self.of.dir, self.lives);
        let own = own.map(|life| self.of.folder(life).join(LOG_FILE));
        let copies = (1..=self.copy).filter(|copy| holds_log(&self.of.copy(*copy)));
        let copies = copies
            .map(|copy| self.of.copy(copy).join(LOG_FILE))
            .filter(|log| goes_on(log));
        let reaches = |found: &(PathBuf, Option<Newest>)| found.1.map(|n| n.receipt_ns);
        own.into_iter()
            .chain(copies)
            .filter_map(newest)
            .max_by_key(reaches)
    }

    /// Takes a `past` line of the program that holds the seat.
    pub(super) fn past_answered(&mut self, line: &str) {
        let mut cells = line.split('\t').skip(1);
        let (Some(verb), Some(ok), Some(said)) = (cells.next(), cells.next(), cells.next()) else {
            return;
        };
        let Some(mut past) = self.past.take() else {
            return;
        };
        if ok != "ok" {
            println!("ORDER REFUSED: {said}");
        } else if verb == "check" {
            let engine = self.of.seat.1;
            let log = match self.follows_a_log() {
                Some(_) => "the copy the standby here follows".to_owned(),
                None => past.log.display().to_string(),
            };
            let reaches = seconds(past.newest);
            println!("{}", would(engine, 3 - engine, &log, reaches, said));
            past.may = Some(Instant::now());
            self.past = Some(past);
        } else if let Err(why) = self.go_on_from(past.log) {
            println!("ORDER GIVEN, but the log cannot be gone on with: {why}");
        }
    }

    /// The order is on the disk. A standby that follows takes over by itself at the end of what it has;
    /// else whatever holds the seat is ended and an engine is started on `log`.
    fn go_on_from(&mut self, log: PathBuf) -> Result<(), String> {
        if self.follows_a_log().is_some() {
            println!("ORDER GIVEN: the standby here goes on");
            return Ok(());
        }
        println!("ORDER GIVEN: an engine goes on with {}", log.display());
        if let Some(mut life) = self.life.take() {
            let _ = life.engine.child.kill();
            let _ = life.engine.child.wait();
            self.say_ended(life.run);
        }
        self.unhold();
        if let Some(folder) = log.parent().filter(|f| f.parent() != Some(self.of.dir)) {
            // The keeper holds the lock of the copy it writes.
            if folder == self.of.copy(self.copy) {
                self.keeper.stop();
                self.copy += 1;
            }
            mark_gone(&log)?;
        }
        (self.ordered, self.started, self.not_mine) = (Some(log), None, false);
        Ok(())
    }
}

/// Whether a copy's log can be gone on with: not one whose session was closed with no switch ordered, nor
/// one that stopped. Closed is looked at first, as the other two are written before it.
fn goes_on(log: &Path) -> bool {
    let closed = durable_path(log).exists();
    !stop_path(log).exists() && (!closed || ordered_path(log).exists())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Derivation: the order names the other machine, at a machine that does not serve. Its first line says
    // up to when the log here reaches and when the other was heard, and no more than that: with no cutoff and
    // never heard it says so.
    // REQ: OA-REG-144
    #[test]
    fn an_order_names_the_other_machine_and_says_only_what_is_known() {
        assert_eq!(refused(2, 1, false), None);
        assert!(refused(2, 2, false).unwrap().ends_with("serve past 1"));
        assert_eq!(refused(2, 1, true).unwrap(), "this engine serves");
        let said = would(2, 1, "the copy", 1_000_000_000, "7");
        assert!(said.contains("What engine 1 confirmed after 2001-09-09T01:46:40Z is not here"));
        assert!(said.contains("last heard 7 s ago") && said.contains("type serve past 1 again"));
        let said = would(2, 1, "the copy", 0, "-");
        assert!(said.contains("holds no cutoff") && said.contains("has not been heard since"));
    }

    // REQ: OA-REG-144
    #[test]
    fn an_orders_first_line_lapses_after_a_minute() {
        assert!(still_counts(Duration::from_millis(59_999)));
        assert!(!still_counts(Duration::from_secs(60)));
    }
}
