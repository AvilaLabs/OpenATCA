//! What a replay says of a session whose log ends before the session did, because the log stopped or
//! the session was killed (OA-REG-078, OA-REG-116). Shell.
//!
//! The log is a true record up to one second and the replay reaches it. After that second the
//! session went on, so the replay says until when it can vouch, takes an end of the log or of its
//! evidence that the stop explains for what it is, and does not say of a command whose outcome was
//! not logged that it had none. The entry chain goes on when the log does not, and the replay says
//! what is written there of such a command and concludes nothing from it: a record of the command
//! says that it was asked for, a refusal behind it that it was refused, and a record with no refusal
//! does not say that it took effect.

use crate::entry_outcome::{Key, Open, Waiting, LINE_MARK, OUTCOME_MARK};
use crate::input_log::InputSide;
use crate::log_stop::{clock, StopNote};
use crate::runtime::RegionalRuntime;
use oa_audit_core::Event;
use oa_audit_log::shell::refusals::{outcome_of, Outcome};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How far a log may be behind the session when nothing went wrong but a crash, in cutoffs: ten
/// behind the one being synced, that one, and the one the session is in. It is a count and no time:
/// the cutoffs of a recording may be a minute apart.
const LOG_LAG_CUTOFFS: usize = crate::durable_sync::CHANNEL_CUTOFFS + 2;

/// What is on the entry chain with the key of one waiting command.
#[derive(Default)]
struct Found {
    /// The sequences of the records that ask for it.
    records: Vec<u64>,
    /// The refusals: the sequence and the reason of each.
    refusals: Vec<(u64, String)>,
    /// How many records and refusals with the key the log itself accounts for, each of a command
    /// that is not waiting.
    others: (usize, usize),
}

impl Found {
    fn other(&mut self, outcome: &Outcome) {
        match outcome {
            Outcome::Accepted => self.others.0 += 1,
            Outcome::Refused(_) => self.others.1 += 1,
        }
    }
}

/// What the entry chain holds behind the position a log ends at.
#[derive(Default)]
struct Behind {
    /// The records, and the time of the last.
    count: u64,
    last_ns: Option<i64>,
    /// Whether one of them says that entries were lost.
    gap: bool,
    /// The session's times later than the log's last cutoff at which commands were entered. Every
    /// command is dated by the cutoff it was entered at, so the session made at least as many
    /// cutoffs that are not in the log.
    cutoffs: usize,
    counted_ns: Option<i64>,
}

impl Behind {
    fn take(&mut self, event: &Event, of_command: bool, log_ends_ns: Option<i64>) {
        self.count = self.count.saturating_add(1);
        self.gap |= event.action == oa_audit_core::Action::ChainGap;
        let Ok(at) = i64::try_from(event.time_ns) else {
            return;
        };
        self.last_ns = Some(at);
        if of_command && Some(at) > self.counted_ns.max(log_ends_ns) {
            self.cutoffs = self.cutoffs.saturating_add(1);
            self.counted_ns = Some(at);
        }
    }

    /// The stop of a log that ends at `log_ends_ns` and whose session goes on here for more cutoffs
    /// than a log is ever behind.
    fn stop(&self, log_ends_ns: i64) -> Option<StopNote> {
        let last = self.last_ns.filter(|_| self.cutoffs > LOG_LAG_CUTOFFS)?;
        Some(StopNote {
            reason: format!(
                "not stated anywhere: the log ends at {} and the entry chain goes on to {}, with commands of {} cutoffs",
                clock(log_ends_ns),
                clock(last),
                self.cutoffs
            ),
            ..StopNote::default()
        })
    }
}

/// The entry chain beside a log, read once.
// A7.2: cold struct, size guard waived; one per replay.
struct Chain {
    /// What was found for each waiting command, in their order.
    found: Vec<Found>,
    behind: Behind,
}

/// The entry chain beside `log`.
pub(crate) fn chain_path(log: &Path) -> PathBuf {
    log.with_file_name(crate::operator::ENTRY_AUDIT_FILE)
}

/// Reads the chain beside `log` for the commands of `open`. `Err` says why it tells nothing: it is
/// not there, or it does not hold the position the log ends at and so is another session's.
fn read_chain(runtime: &RegionalRuntime, log: &Path, open: &Open) -> Result<Chain, String> {
    let name = crate::operator::ENTRY_AUDIT_FILE;
    let path = chain_path(log);
    if oa_sealed::open_regular(&path).is_err() {
        return Err(format!("no {name} is beside the log"));
    }
    let reached = crate::runtime::regional_entry_checkpoint(runtime).unwrap_or_else(|| {
        // A log with no chain has no entries, and nothing to look for.
        oa_audit_core::genesis()
    });
    let ends_ns = crate::runtime::regional_clock_ns(runtime);
    let mut found: Vec<Found> = open.waiting.iter().map(|_| Found::default()).collect();
    for (key, outcome) in &open.queued {
        for found in with_key(open, &mut found, |waiting| waiting == key) {
            found.other(outcome);
        }
    }
    let mut behind = Behind::default();
    let read = crate::entry_audit::walk_chain(&path, reached, &mut |record| {
        let outcome = outcome_of(&record.event);
        if record.sequence > reached.count {
            behind.take(&record.event, outcome.is_some(), ends_ns);
        }
        let Some(outcome) = outcome else { return };
        // A record the log had on the chain is of the command the log says it is of.
        let of_a_waiting = |w: &Waiting| w.sequence == Some(record.sequence);
        let of_another = record.sequence <= reached.count && !open.waiting.iter().any(of_a_waiting);
        for found in with_key(open, &mut found, |key| key.is_of(&record.event)) {
            if of_another {
                found.other(&outcome);
            }
            match &outcome {
                Outcome::Accepted => found.records.push(record.sequence),
                Outcome::Refused(why) => found.refusals.push((record.sequence, why.clone())),
            }
        }
    });
    read.map(|()| Chain { found, behind })
        .map_err(|why| format!("the {name} beside the log {why}"))
}

/// What was found so far for each waiting command whose key `is`.
fn with_key<'a>(
    open: &'a Open,
    found: &'a mut [Found],
    is: impl Fn(&Key) -> bool + 'a,
) -> impl Iterator<Item = &'a mut Found> {
    let waiting = open.waiting.iter().zip(found);
    waiting
        .filter(move |(waiting, _)| waiting.key.as_ref().is_some_and(&is))
        .map(|(_, found)| found)
}

/// The four things two commands may have in common, in words.
const KEY_TEXT: &str = "position, action, target and time";

/// What is written of `waiting` on the chain, in words. `commands` is how many commands of the log
/// have its key, at the least, and `unknown` says why the outcome cannot be known where no refusal
/// says it. `last_second` is whether the log ends in the second the command was entered in: one more
/// like it may then have come after the log's end.
fn written(
    waiting: &Waiting,
    found: &Found,
    commands: usize,
    unknown: &str,
    last_second: bool,
) -> String {
    let another = if last_second {
        "; the log ends in the second it was entered in, so an entry like it may have come after"
    } else {
        ""
    };
    match (found.records.as_slice(), found.refusals.as_slice()) {
        ([], []) => format!("no record of its {KEY_TEXT} is on the entry chain; {unknown}"),
        ([], [(refusal, why)]) if commands == 1 && waiting.sequence.is_none() => format!(
            "no record of its {KEY_TEXT} is on the entry chain, and a refusal is, {refusal}: {why}{another}"
        ),
        ([record], []) if commands == 1 && waiting.sequence.is_none_or(|n| n == *record) => {
            let another = if waiting.sequence.is_none() { another } else { "" };
            format!("recorded as {record}, no refusal on the chain; {unknown}{another}")
        }
        ([record], [(refusal, why)])
            if commands == 1
                && refusal > record
                && waiting.sequence.is_none_or(|n| n == *record) =>
        {
            format!("recorded as {record} and refused as {refusal}: {why}{another}")
        }
        (records, refusals) => {
            let list = |numbers: &mut dyn Iterator<Item = u64>| {
                let numbers: Vec<String> = numbers.map(|n| n.to_string()).collect();
                if numbers.is_empty() {
                    "none".to_owned()
                } else {
                    numbers.join(" ")
                }
            };
            format!(
                "the chain cannot tell which: its {KEY_TEXT} are those of {commands} command(s) of the log, records {}, refusals {}; {unknown}",
                list(&mut records.iter().copied()),
                list(&mut refusals.iter().map(|(n, _)| *n)),
            )
        }
    }
}

/// How the session of a log closed, by its manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Close {
    /// No manifest of this log is beside it: the session was killed, or its files are elsewhere.
    NotStated,
    /// There is a manifest and it is of a close that did not finish.
    Unfinished,
    /// It closed in order; `lost` is whether the manifest says that entries were lost.
    InOrder { lost: bool },
}

/// Why what became of a command that has no refusal is not known.
fn unknown(stopped: Option<&StopNote>, close: Close, gap: bool) -> String {
    let mut why = Vec::new();
    if let Some(note) = stopped {
        why.push(note.at_ns.map_or_else(
            || "the log had stopped".to_owned(),
            |at| format!("the log had stopped at {}", clock(at)),
        ));
    }
    match close {
        Close::NotStated => why.push("no manifest of the session's close is beside it".to_owned()),
        Close::Unfinished => why.push("the session's close did not finish".to_owned()),
        Close::InOrder { .. } => {}
    }
    if gap || close == (Close::InOrder { lost: true }) {
        why.push("entries were lost from the chain".to_owned());
    }
    if why.is_empty() {
        why.push("the log does not say".to_owned());
    }
    format!("whether it took effect is not known: {}", why.join(", "))
}

/// One line for each command of `open`, with what is written of it on `chain`.
fn lines(
    open: &Open,
    chain: &Result<Chain, String>,
    stopped: Option<&StopNote>,
    close: Close,
    ends_ns: Option<i64>,
) -> Vec<String> {
    let gap = chain.as_ref().is_ok_and(|chain| chain.behind.gap);
    let unknown = unknown(stopped, close, gap);
    let mut lines = Vec::with_capacity(open.waiting.len());
    for (at, waiting) in open.waiting.iter().enumerate() {
        let mut sequence = waiting.sequence;
        let what = match (chain, &waiting.key) {
            (Err(why), _) => format!("{why}; {unknown}"),
            (Ok(_), None) => format!("the entry chain takes no record of it; {unknown}"),
            (Ok(chain), Some(key)) => {
                let nothing = Found::default();
                let found = chain.found.get(at).unwrap_or(&nothing);
                let alike = open.waiting.iter().filter(|w| w.key.as_ref() == Some(key));
                // A command refused after its record has both, so the two are not added.
                let commands = alike.count() + found.others.0.max(found.others.1);
                if let ([record], 1) = (found.records.as_slice(), commands) {
                    sequence = Some(*record);
                }
                let last_second =
                    waiting.between_cutoffs && i64::try_from(key.time_ns).ok() >= ends_ns;
                written(waiting, found, commands, &unknown, last_second)
            }
        };
        lines.push(format!(
            "{OUTCOME_MARK}\t{}\t{}\t{}\t{what}",
            sequence.map_or_else(|| "-".to_owned(), |n| n.to_string()),
            waiting.command,
            waiting.position,
        ));
    }
    lines
}

/// `text` followed by the commands the log says were refused, by what the chain beside the log holds
/// of those it ends on with no outcome, and by how far the chain goes on past the log. `stopped` is
/// the stop of the log, when it is known to have stopped.
pub(crate) fn with_outcomes(
    mut text: String,
    runtime: &RegionalRuntime,
    log: &Path,
    stopped: Option<&StopNote>,
) -> String {
    let (listed, omitted) = crate::runtime::regional_unapplied(runtime);
    let refused = |entry: &&crate::entry_outcome::Unapplied| {
        entry.why != crate::entry_outcome::Why::NoOutcome
    };
    for entry in listed.iter().filter(refused) {
        text.push_str(&format!("\n{}", entry.line()));
    }
    if omitted > 0 {
        text.push_str(&format!("\n{LINE_MARK}_omitted\t{omitted}"));
    }
    let open = crate::runtime::regional_open_entries(runtime);
    let chain = read_chain(runtime, log, &open);
    let ends_ns = crate::runtime::regional_clock_ns(runtime);
    for line in lines(&open, &chain, stopped, crate::cli::close_of(log), ends_ns) {
        text.push_str(&format!("\n{line}"));
    }
    if let Some(behind) = chain.ok().map(|chain| chain.behind).filter(|b| b.count > 0) {
        text.push_str(&format!(
            "\nentry_chain_after_log\t{}\t{}",
            behind.count,
            behind.last_ns.map_or_else(|| "-".to_owned(), clock)
        ));
    }
    text
}

/// The last lines of the replay of a log that stopped: the stop, and until when the replay can
/// vouch, given how many `records` it applied. A replay that did not match vouches for nothing and
/// says the stop only.
pub(crate) fn closing_lines(
    runtime: &RegionalRuntime,
    note: &StopNote,
    records: Option<u64>,
) -> String {
    let mut text = note.text();
    let Some(records) = records else {
        return text;
    };
    if let Some(kept) = note.records.filter(|kept| *kept > records) {
        text.push_str(&format!(
            "\nTHE LOG HOLDS {records} OF THE {kept} RECORDS IT IS SAID TO HAVE KEPT"
        ));
    }
    text.push_str(&match crate::runtime::regional_clock_ns(runtime) {
        Some(at) => format!(
            "\nTHIS REPLAY VOUCHES FOR THE SESSION TO {} AND FOR NOTHING AFTER IT",
            clock(at)
        ),
        None => "\nTHIS REPLAY VOUCHES FOR NO SECOND OF THE SESSION".to_owned(),
    });
    text
}

/// The stop of a log that nothing states and that the entry chain beside it gives away: the chain
/// holds the position the replay reached and goes on through the commands of more cutoffs than a log
/// is ever behind. Fewer say nothing: the time between them does not, since a recording has gaps.
pub(crate) fn told_by_the_chain(runtime: &RegionalRuntime, log: &Path) -> Option<StopNote> {
    let ends_ns = crate::runtime::regional_clock_ns(runtime)?;
    let chain = read_chain(runtime, log, &Open::default()).ok()?;
    chain.behind.stop(ends_ns)
}

/// As [`told_by_the_chain`], from the files alone and with no replay: `log` is a whole log for
/// `adaptation`, and `tail` the chain's position at the last frame of its evidence. Used where a run
/// is about to be passed on as a whole one.
pub(crate) fn told_by_the_files(
    log: &Path,
    adaptation: &[u8; 32],
    tail: [u8; 32],
) -> Option<StopNote> {
    use crate::input_log::LogInput;
    let source = crate::input_log_file::open_log(log).ok()?;
    let mut reader = crate::input_log::StreamReader::new(source, adaptation).ok()?;
    let mut ends_ns = None;
    while let Ok(Some((_, input))) = reader.next_record() {
        if let LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } = &input {
            ends_ns = Some(batch.receipt_ns);
        }
    }
    let ends_ns = ends_ns?;
    let start = oa_audit_core::genesis();
    let (mut reached, mut behind) = (tail == start.tail, Behind::default());
    crate::entry_audit::walk_chain(&chain_path(log), start, &mut |record| {
        if reached {
            let of_command = outcome_of(&record.event).is_some();
            behind.take(&record.event, of_command, Some(ends_ns));
        }
        reached |= record.digest == tail;
    })
    .ok()?;
    behind.stop(ends_ns)
}

/// Replays the log of a session it stopped in, and compares it with `live`, its evidence, when that
/// is given. Gives the text of the replay and the records applied. An end the stop explains is
/// said and is no error: a last record or a last line of the evidence that was being written, and
/// evidence that ends before the log does. Any other fault or difference is the error it always is.
pub(crate) fn replay<R: crate::input_log_set::LogSource, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    live: Option<E>,
) -> Result<(String, u64), String> {
    use crate::input_log_file::{fault_text, replay_lines_from, replay_stopped_check};
    let (mut text, records, fault) = match live {
        None => {
            let (lines, fault) = replay_lines_from(runtime, side, source);
            (lines.join("\n"), lines.len(), fault)
        }
        Some(live) => {
            let checked = replay_stopped_check(runtime, side, source, live)?;
            let mut text = format!("replay matches live evidence: {} records", checked.matched);
            if checked.not_compared > 0 {
                text.push_str(&format!(
                    "; the evidence ends there and {} records after it were not compared",
                    checked.not_compared
                ));
            }
            let records = checked.matched.saturating_add(checked.not_compared);
            (text, records, checked.fault)
        }
    };
    if let Some(fault) = fault {
        if !fault.reason.starts_with("truncated") {
            return Err(fault_text(&fault));
        }
        text.push_str(&if fault
            .reason
            .starts_with(crate::input_log_set::NEXT_NOT_THERE)
        {
            format!("\n{}", fault_text(&fault))
        } else {
            format!(
                "\nthe log ends in a record that was being written when it stopped (record {})",
                fault.record
            )
        });
    }
    Ok((text, records as u64))
}

#[cfg(test)]
#[path = "stopped_replay_tests.rs"]
mod tests;
