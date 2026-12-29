//! The standby: a separate process steps the session of a live engine from the input log that engine
//! is writing, as it is written, and writes the same records to a log of its own (OA-REG-137). Shell
//! (B1, B3, B7).
//!
//! It applies every whole record as soon as the file holds it, whether or not the disk does: what a
//! process wrote stays with the system when the process dies. A record not yet whole is waited for,
//! never judged. Where the live log goes on in a new file the standby does, and so does its own log.
//! It ends when the live log does: closed, stopped, or left by an engine that is gone, which the lock
//! beside the log tells (`log_lock`). Then, or when an operator has ordered it, a standby
//! in step that has a feed of its own goes on with the session in the live engine's place (OA-REG-139).
//! With a seat (OA-REG-144) neither the lock nor the successor's name says so: it goes on when the seat
//! says that the session is its own.

use crate::commands::read_stamp;
use crate::host_faults::{of_takeover, Cover, CoverWatch, HostWatch};
use crate::input_log::{Applied, InputSide, LogInput, StreamReader};
use crate::input_log_file::{durable_path, fault_text, FileLog, LogSummary};
use crate::input_log_recover::{apply_records, begin_own_run, carry_chain, Carried};
use crate::input_log_set::{head_in, FileSet, LogSource, NextHeader};
use crate::input_log_state_between::Prefix;
use crate::log_lock::{succeed, successor_path, Watch};
use crate::log_stop::{known, stop_path, StopNote};
use crate::operator::served::Console;
use crate::operator::ENTRY_AUDIT_FILE;
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::session_change::record_order_past;
use crate::spare_rebuild::{named, refuse_training, Mode};
use crate::standby_seat::{closed_then, Judged, Seated};
pub use crate::standby_seat::{
    leave_order, leave_unmarked, mark_served, ordered_path, served_path, Seat,
};
use crate::switch_answers::Answers;
use crate::ReceiptBatch;
use std::cell::Cell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long the standby sleeps at the end of the live log before it looks for more. A cutoff comes
/// each second, so this adds little to how far the standby is behind and costs little when idle.
const TAIL_POLL: Duration = Duration::from_millis(2);

/// The cutoffs a standby keeps of its own feed, the newest: more seconds than the live log can lack when
/// its engine is lost. The log is up to 10 s behind the picture on a slow disk (`durable_sync`), an
/// engine that hangs is given up after 2.5 s, and a switch takes less than 5.
const HELD_CUTOFFS: usize = 20;

/// How long after a takeover nothing may be shown while newer cutoffs than the one just stepped are
/// held: past it a longer silence is worse than a picture a little older than the last one shown.
const LONGEST_SILENT: Duration = Duration::from_secs(1);

#[path = "standby_state.rs"]
pub(crate) mod state;
use state::{Begun, Wanted};

/// The standby's own log, in its directory.
pub const LOG_FILE: &str = "session.oalog";

/// Why a session is not gone on with by a standby that takes entries.
pub(crate) const NO_ENTRIES: &str =
    "the live session takes no entries and this standby does; REPORT TO TECHNICIAN";

/// How the live log ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Its session closed it.
    Finished,
    /// The log stopped, and its session may have gone on without it.
    Stopped,
    /// Its engine is gone and closed nothing.
    EngineGone,
    /// Its engine is gone, and another standby went on from it.
    Succeeded,
    /// The seat of this standby says that the session is its own.
    Mine,
}

/// Whether the standby goes on with the session in the live engine's place. This alone decides it, so a
/// third party that has to agree is asked here.
fn goes_on(end: Option<End>, in_step: bool, ordered: bool) -> bool {
    let engine_ended = match end {
        Some(End::EngineGone | End::Mine) => true,
        Some(End::Finished) => ordered,
        // The session of a stopped log went on without it, and another standby has this one.
        Some(End::Stopped | End::Succeeded) | None => false,
    };
    engine_ended && in_step
}

/// What a standby hears itself, held until it is known whether the live log has it.
pub(crate) struct Held<'a> {
    feed: Receiver<ReceiptBatch>,
    /// See [`Own::at`], and what it was last told.
    at: &'a mut dyn FnMut(Option<i64>),
    told: Option<i64>,
    pub(crate) cutoffs: VecDeque<ReceiptBatch>,
    /// The receipt time of the newest cutoff given up for a later one.
    dropped: Option<i64>,
}

impl Held<'_> {
    /// Takes what the feed has by now; `applied` is the receipt time of the last cutoff from the log.
    fn listen(&mut self, applied: Option<i64>) {
        if self.told != applied {
            self.told = applied;
            (self.at)(applied);
        }
        while let Ok(batch) = self.feed.try_recv() {
            if self.cutoffs.len() == HELD_CUTOFFS {
                self.dropped = self.cutoffs.pop_front().map(|old| old.receipt_ns);
            }
            (self.at)(applied);
            self.cutoffs.push_back(batch);
        }
    }

    /// Takes what the feed has by now, giving none up, and says whether a cutoff is held behind the one
    /// last given out. For a session that has gone on.
    fn newer_held(&mut self) -> bool {
        while let Ok(batch) = self.feed.try_recv() {
            self.cutoffs.push_back(batch);
        }
        !self.cutoffs.is_empty()
    }

    /// The next cutoff after `last`, waited for; none when the feed has ended.
    fn next_after(&mut self, last: Option<i64>) -> Option<ReceiptBatch> {
        loop {
            match self.next_within(last, Duration::from_secs(1)) {
                Next::Cutoff(batch) => return Some(batch),
                Next::NotYet => {}
                Next::Ended => return None,
            }
        }
    }

    /// The next cutoff after `last`, if one comes within `wait`.
    fn next_within(&mut self, last: Option<i64>, wait: Duration) -> Next {
        loop {
            let batch = match self.cutoffs.pop_front() {
                Some(batch) => batch,
                None => match self.feed.recv_timeout(wait) {
                    Ok(batch) => batch,
                    Err(RecvTimeoutError::Timeout) => return Next::NotYet,
                    Err(RecvTimeoutError::Disconnected) => return Next::Ended,
                },
            };
            if last.is_none_or(|last| batch.receipt_ns > last) {
                return Next::Cutoff(batch);
            }
        }
    }
}

/// Which of the cutoffs stepped after a takeover are shown (OA-REG-139). Both engines hear the same
/// feed, so the one before cannot have shown a cutoff newer than the newest the feed has given: while
/// a newer one is held, a frame may be of an older picture than a display has had, and is kept back.
struct Newest {
    taken: Instant,
    /// A frame has gone out: every later one does.
    out: bool,
}

impl Newest {
    fn shows(&mut self, newer_held: bool) -> bool {
        self.out = self.out || !newer_held || since(self.taken) >= LONGEST_SILENT;
        self.out
    }
}

#[cfg(not(test))]
fn since(taken: Instant) -> Duration {
    taken.elapsed()
}

#[cfg(test)]
use test_clock::since;

/// What a feed has for a session that looks at it between entries.
// A7.2: cold enum, size guard waived; one per look.
pub(crate) enum Next {
    Cutoff(ReceiptBatch),
    NotYet,
    Ended,
}

/// What a standby takes over with: its own feed, and where each frame it then makes is given.
pub struct Own<'a> {
    pub feed: Receiver<ReceiptBatch>,
    /// Told, as long as the standby follows, the receipt time of the last cutoff it has applied from the
    /// live log: when it has a new one, and at each cutoff its feed gives. So it says where the standby is,
    /// and that it runs, whether or not the live engine does anything.
    pub at: &'a mut dyn FnMut(Option<i64>),
    /// Set when an operator has ordered the switch. The live engine's session is then closed, by its
    /// own program, and the standby goes on from where it ended.
    pub ordered: &'a AtomicBool,
    /// Set when the session it serves after the switch is to end: no cutoff is stepped from then on.
    pub closed: &'a AtomicBool,
    /// Called once the session is this standby's, which no other can then take, and before anything else is
    /// done: up to a second before the first frame. What displays connect to is opened here.
    pub taken: &'a mut dyn FnMut(),
    /// Given each frame it makes once it serves, but not those of cutoffs it steps to catch up with its
    /// feed ([`LONGEST_SILENT`]).
    pub shown: &'a mut dyn FnMut(&RegionalRuntime, &Applied),
    /// The entry audit chain of the live engine, for one that has a chain: a record it holds and its log
    /// does not is carried to the standby's own.
    pub old_chain: Option<&'a Path>,
    /// What stands behind it once it serves, asked before each cutoff.
    pub cover: &'a dyn Fn() -> Option<Cover>,
    /// Who may serve, for a standby of a session with seats. It steps no cutoff unless the seat says
    /// that the session is its own.
    pub seat: Option<&'a dyn Seat>,
}

/// How long the end of a served session waits for its entries' records to be on the chain and in its
/// log. The next engine of an ordered switch waits for this end: of the switch's 5 s the next cutoff
/// takes 1.0, the writes that make the standby serve 0.8, and the first frame and the display 0.36.
const END_ENTRY_WAIT: Duration = Duration::from_secs(2);

/// Steps the session at each cutoff `next` gives, through its log, with the notices of its host and of
/// its `cover` (none for a session without a standby by choice), and gives each result to `shown`.
/// Returns the count of the cutoffs.
pub fn serve(
    runtime: &mut RegionalRuntime,
    log: &mut FileLog,
    mut watch: HostWatch,
    mut next: impl FnMut() -> Option<ReceiptBatch>,
    shown: &mut dyn FnMut(&RegionalRuntime, &Applied),
    cover: &dyn Fn() -> Option<Cover>,
) -> u64 {
    let mut cutoffs = 0;
    let mut covered = CoverWatch::default();
    while let Some(batch) = next() {
        let stamp = read_stamp();
        let of_cover = covered.before_cutoff(cover());
        let notices = watch.before_cutoff(stamp).into_iter().chain(of_cover);
        for notice in notices.flatten() {
            let input = LogInput::HostNotice {
                class: notice.class,
                value: notice.value,
            };
            log.apply(runtime, &input);
        }
        let applied = log.apply(runtime, &LogInput::Step { batch, stamp });
        watch.after_frame(stamp.monotonic_ns, read_stamp().monotonic_ns);
        shown(runtime, &applied);
        if let Some(frame) = applied.frame {
            crate::runtime::regional_reclaim(runtime, *frame);
        }
        log.frame_out(runtime);
        cutoffs += 1;
    }
    // What the last inputs queued for the chain is taken into the log before it ends, or a replay of it
    // gives a shorter chain. What was found waiting is settled first, where no cutoff has done it.
    log.settle_due(runtime);
    log.drain_entries_until(runtime, Instant::now() + END_ENTRY_WAIT);
    cutoffs
}

/// A log as it grows, in the file it is in. It ends once what is beside its first file says that
/// nothing more comes and every byte written before that has been read.
struct Tail<'a, 'b> {
    files: FileSet,
    number: u32,
    current: File,
    finished: PathBuf,
    /// The mark of an ordered switch.
    order: PathBuf,
    stopped: PathBuf,
    successor: PathBuf,
    /// The live log's lock; none with a seat.
    live: Option<&'a mut Watch>,
    seat: Option<&'a Seated<'a>>,
    /// Whether it is in step, for a seat.
    judged: Judged,
    held: Option<&'a mut Held<'b>>,
    applied: &'a Cell<Option<i64>>,
    end: &'a Cell<Option<End>>,
}

impl LogSource for BufReader<Tail<'_, '_>> {
    fn next_head(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        let tail = self.get_ref();
        head_in(&tail.files, tail.number.saturating_add(1))
    }

    fn elsewhere(&self) -> String {
        self.get_ref().files.elsewhere()
    }

    fn enter_next(&mut self) -> std::io::Result<()> {
        // What a crash left behind the last whole record of the old file is no part of the next.
        self.consume(self.buffer().len());
        let tail = self.get_mut();
        let next = tail.number.saturating_add(1);
        tail.current = opened(&tail.files, next)?;
        tail.number = next;
        Ok(())
    }
}

impl Read for Tail<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if let Some(held) = self.held.as_mut() {
                held.listen(self.applied.get());
            }
            if let Some(seat) = self.seat {
                seat.tell(&mut self.judged, self.applied.get(), self.held.as_deref());
            }
            let ended = self.end.get().is_some();
            let n = self.current.read(buf)?;
            if n > 0 || ended {
                return Ok(n);
            }
            if let Some(seat) = self.seat {
                self.end.set(self.end_by(seat)?);
                if self.end.get().is_none() {
                    std::thread::sleep(TAIL_POLL);
                }
                continue;
            }
            // The lock before the files: an engine that ends as it should closes its log before it
            // lets go, so a free lock and no file is an engine that died.
            let gone = match self.live.as_mut() {
                Some(live) => live.engine_gone()?,
                None => false,
            };
            // A log that stopped is closed as well when its session ends, and then it is one that stopped.
            let (finished, stopped) =
                closed_then(|| self.finished.exists(), || self.stopped.exists());
            if stopped {
                self.end.set(Some(End::Stopped));
            } else if finished {
                self.end.set(Some(End::Finished));
            } else if self.successor.exists() {
                self.end.set(Some(End::Succeeded));
            } else if gone {
                self.end.set(Some(End::EngineGone));
            } else {
                std::thread::sleep(TAIL_POLL);
            }
        }
    }
}

impl Tail<'_, '_> {
    /// The end with a seat. A log that stopped, or that its engine closed with no switch ordered, is one
    /// no standby goes on from; else the seat alone says when the session is this standby's. The order is
    /// given to this standby, or left beside the log by the engine that serves.
    fn end_by(&self, seat: &Seated<'_>) -> std::io::Result<Option<End>> {
        let (finished, left) = closed_then(|| self.finished.exists(), || self.order.exists());
        if left {
            seat.seat.ordered();
        }
        let ordered = left || seat.ordered.load(Ordering::Acquire);
        Ok(if self.stopped.exists() {
            Some(End::Stopped)
        } else if finished && !ordered {
            Some(End::Finished)
        } else {
            // What a copy gets after this was confirmed to nobody: all that was waited until the copy had it.
            let mine = seat.seat.mine().map_err(std::io::Error::other)?;
            mine.then_some(End::Mine)
        })
    }
}

/// File `number` of a log, open to be followed.
fn opened(files: &FileSet, number: u32) -> std::io::Result<File> {
    match oa_sealed::open_regular(&files.file(number)) {
        Ok((file, _)) => Ok(file),
        Err(error) => Err(files.missing(number).unwrap_or(error)),
    }
}

/// What a standby reached at the end of the live log.
// A7.2: cold struct, size guard waived; one per standby.
#[derive(Clone, Debug)]
pub struct Followed {
    pub records: u64,
    pub cutoffs: u64,
    /// The state digest at the last cutoff.
    pub last_state: Option<[u8; 32]>,
    /// Where the live log stopped, if it did: the standby is out of step from there.
    pub stopped: Option<StopNote>,
    /// The live engine died and closed nothing.
    pub engine_gone: bool,
    /// Whether the standby had a feed of its own: without one it goes on with no session, and leaves
    /// that to a standby that has.
    pub has_feed: bool,
    /// Whether an operator had ordered the switch.
    pub ordered: bool,
    /// The cutoffs it made itself after it took over, if it did.
    pub took_over: Option<u64>,
    /// Its feed gave more cutoffs than it holds before the live log had them: the session lacks some.
    pub feed_lost: bool,
    /// What the live engine's entry audit chain held behind the last flush its log holds.
    pub chain: crate::entry_chain_start::Carried,
    /// The close of the standby's own log.
    pub own: LogSummary,
    /// One line for each weather file the live log names that could not be had.
    pub weather_missing: Vec<String>,
    /// The file it began from and the records before it, when it began from a state.
    pub from: Option<(u32, u64)>,
    /// What it said of the states it refused, or that it had none.
    pub said: Vec<String>,
}

impl Followed {
    /// Whether the standby holds the live session to its end, in its own log as well.
    pub fn in_step(&self) -> bool {
        self.stopped.is_none() && self.own.stop.is_none() && self.weather_missing.is_empty()
    }

    /// The report, one `name<TAB>value` line each.
    pub fn text(&self) -> String {
        let state = self
            .last_state
            .map_or_else(|| "none".to_owned(), |d| oa_sha256::to_hex(&d));
        let mut out = format!(
            "standby\trecords {}\tcutoffs {}\nstate_sha256\t{state}\nstandby {}",
            self.records,
            self.cutoffs,
            self.own.line()
        );
        if let Some((file, skipped)) = self.from {
            out.push_str(&format!("\nfrom\t{file}\t{skipped}"));
        }
        for line in &self.said {
            out.push_str(&format!("\n{line}"));
        }
        if let Some(note) = &self.stopped {
            out.push_str(&format!(
                "\nOUT OF STEP: the live log stopped\n{}",
                note.line()
            ));
        }
        if self.engine_gone {
            out.push_str("\nthe live engine is gone");
            if !self.has_feed {
                out.push_str(", and this standby has no feed to go on with");
            }
        }
        if let Some(cutoffs) = self.took_over {
            out.push_str(&format!("\ntook over\tcutoffs {cutoffs}"));
        } else if self.ordered {
            out.push_str("\nSWITCH REFUSED: the standby is not in step");
        }
        if self.feed_lost {
            out.push_str("\nthe session lacks cutoffs its feed gave while it was not in step");
        }
        for line in &self.weather_missing {
            out.push_str(&format!("\nweather_missing\t{line}"));
        }
        out
    }
}

/// Where a standby is when the live log has ended.
// A7.2: cold struct, size guard waived; one per standby.
struct Reached {
    carried: Carried,
    /// What it answers for that engine if it goes on.
    answers: Answers,
    end: Option<End>,
    in_step: bool,
    weather_missing: Vec<String>,
    from: Option<(u32, u64)>,
    /// Where the state it began from was read.
    state: Option<PathBuf>,
    said: Vec<String>,
    /// The lock of the live log, this one's once that engine is gone; none with a seat.
    _live: Option<Watch>,
}

/// Follows the live log at `log` until it ends, on `runtime`, built as the live session's was, and
/// writes what it applies to the log that `copy` makes once the live one can be followed. With
/// `wanted` it begins from the newest state there is, and `runtime` is the one read from it. One on an
/// issued package has its approval first (OA-AUDIT-025).
fn follow_out(
    runtime: &mut RegionalRuntime,
    log: &Path,
    wanted: Option<&Wanted<'_>>,
    copy: impl FnOnce([u8; 32], Option<NextHeader>, Option<&Prefix>) -> Result<FileLog, String>,
    held: Option<&mut Held<'_>>,
    seat: Option<&Seated<'_>>,
) -> Result<(FileLog, Reached), String> {
    crate::runtime::package_approval::regional_may_go_on(runtime)?;
    let files = FileSet::of(log).map_err(|e| format!("guarded input: {e}"))?;
    let (mut said, mut begun) = (Vec::new(), None);
    if let Some(wanted) = wanted {
        begun = state::newest(wanted, &files, &mut said, &|_| Ok(()))?;
    }
    let (mut number, mut start, mut state, mut held_before) = (0, None, None, None);
    if let Some(begun) = begun {
        let Begun {
            runtime: read,
            side,
            beside,
            header,
            held: inside,
            state: read_from,
        } = *begun;
        *runtime = *read;
        number = header.file;
        start = Some((header, side, beside));
        // What a later standby needs is the state the file begins with, not one inside it.
        let first = || Some(files.state(number)).filter(|path| number > 0 && path.exists());
        state = match inside {
            Some(_) => first(),
            None => Some(read_from),
        };
        held_before = inside;
    }
    let file = opened(&files, number).map_err(|e| format!("guarded input: {e}"))?;
    // A state is of the session's mode, or it is not taken.
    if start.is_none() || (number == 0 && held_before.is_some()) {
        refuse_training(&file, log, Mode::Live)?;
    }
    let mut live = match seat {
        Some(_) => None,
        None => Some(Watch::new(log)?),
    };
    let (end, applied) = (Cell::new(None), Cell::new(None));
    let tail = Tail {
        files,
        number,
        current: file,
        finished: durable_path(log),
        order: ordered_path(log),
        stopped: stop_path(log),
        successor: successor_path(log),
        live: live.as_mut(),
        seat,
        judged: Judged::default(),
        held,
        applied: &applied,
        end: &end,
    };
    let adaptation = regional_adaptation_sha256(runtime);
    let tail = BufReader::with_capacity(1 << 16, tail);
    let header = start.as_ref().map(|(header, ..)| *header);
    let reader = match header {
        Some(header) if header.file > 0 => StreamReader::from_file(tail, &adaptation, &header),
        _ => StreamReader::new(tail, &adaptation),
    };
    let mut reader = reader.map_err(|fault| named(&fault, log, runtime))?;
    let mut copy = copy(adaptation, header, held_before.as_ref())?;
    // As long as it follows it goes on where the live log does, and from then on when it is due.
    copy.go_on_in_new_files();
    copy.go_on_at_frame_out();
    copy.states_while_following();
    let (mut carried, mut answers) = (Carried::default(), Answers::default());
    let from = header.map(|header| {
        let first = held_before
            .as_ref()
            .map_or(header.sequence, |held| held.at.0);
        (header.file, first)
    });
    if let Some(held) = &held_before {
        let passed = reader.skip_to(held.at.0);
        passed.map_err(|fault| named(&fault, log, runtime))?;
    }
    if let Some((_, side, beside)) = start {
        *copy.side_mut() = side;
        carried = beside.carried;
        copy.restore(beside);
    }
    copy.begin_rebuild();
    let weather = crate::weather::WeatherReplay::of(log).keeping(copy.path());
    crate::runtime::regional_replay_weather(runtime, Some(weather.clone()));
    applied.set(carried.last_receipt_ns);
    let mut reached = |carried: &Carried, stopped: bool| {
        applied.set(carried.last_receipt_ns);
        if let Some(seat) = seat {
            seat.own_stopped.set(stopped);
        }
    };
    let followed = (&mut carried, &mut answers);
    let fault = apply_records(&mut reader, &mut copy, runtime, followed, &mut reached)?;
    drop(reader);
    let end = end.get();
    // A log its engine did not close may end inside a record.
    let torn = end != Some(End::Finished);
    if let Some(fault) = fault.filter(|fault| !(torn && fault.reason.starts_with("truncated"))) {
        return Err(fault_text(&fault));
    }
    if end == Some(End::Succeeded) {
        return Err(format!("another standby went on from {}", log.display()));
    }
    // What its own disk did not take is known before it is decided whether it goes on.
    copy.end_rebuild();
    let weather_missing = weather.missing_lines();
    let reached = Reached {
        carried,
        answers,
        end,
        in_step: copy.stop().is_none() && weather_missing.is_empty(),
        weather_missing,
        from,
        state,
        said,
        _live: live,
    };
    Ok((copy, reached))
}

impl Reached {
    /// Ends the rebuild of a session that goes on from here, in `copy`; see [`Own::old_chain`]. What it
    /// lacks of the old one, cutoffs (`lacking`) or audit records, is in the log and so on the displays.
    fn begin(
        &mut self,
        old_chain: Option<&Path>,
        runtime: &mut RegionalRuntime,
        copy: &mut FileLog,
        lacking: bool,
    ) -> Result<crate::entry_chain_start::Carried, String> {
        copy.states_between_files();
        copy.begin_rebuild();
        begin_own_run(copy, runtime, &self.carried)?;
        copy.end_rebuild();
        let chain = carry_chain(old_chain, runtime, copy)?;
        runtime.carry_answers(std::mem::take(&mut self.answers).finish());
        for notice in of_takeover(lacking, &chain).into_iter().flatten() {
            let (class, value) = (notice.class, notice.value);
            copy.apply_strict(runtime, &LogInput::HostNotice { class, value })?;
        }
        crate::runtime::regional_replay_weather(runtime, None);
        Ok(chain)
    }

    /// The watch on the host of that session.
    fn watch(&self) -> HostWatch {
        (self.carried.last_stamp)
            .map_or_else(HostWatch::new, |last| HostWatch::after_restart(last, false))
    }
}

/// Follows the live log at `log` as [`follow_out`] does, with a log ([`LOG_FILE`]) and audit chains of its
/// own in the new directory `own_dir`. With `own` it goes on with the session when [`goes_on`] says so,
/// until its feed ends. An error is a fault of the live log, a session the standby cannot be in step
/// with, or an engine that is gone and that another standby went on from.
pub fn stand_by(
    runtime: RegionalRuntime,
    log: &Path,
    own_dir: &Path,
    own: Option<Own<'_>>,
) -> Result<Followed, String> {
    stand_by_for((runtime, None), log, own_dir, own, None)
}

/// [`stand_by`] of a session that takes entries (OA-REG-141): `console` takes them once it goes on. The
/// entry audit chain of the live engine is then the one beside its log.
pub fn stand_by_console(
    runtime: RegionalRuntime,
    log: &Path,
    own_dir: &Path,
    own: Own<'_>,
    console: Console<'_>,
) -> Result<Followed, String> {
    stand_by_for((runtime, None), log, own_dir, Some(own), Some(console))
}

/// As [`stand_by`] and [`stand_by_console`], but from the newest state of the live log (OA-REG-156):
/// `fresh` builds another runtime as `runtime` was before `console` took it, one for each state read.
pub fn stand_by_from_state(
    runtime: RegionalRuntime,
    fresh: &dyn Fn() -> Result<RegionalRuntime, String>,
    log: &Path,
    own_dir: &Path,
    own: Option<Own<'_>>,
    console: Option<Console<'_>>,
) -> Result<Followed, String> {
    stand_by_for((runtime, Some(fresh)), log, own_dir, own, console)
}

/// The runtime of a standby, and what builds another for a standby that begins from a state.
type Built<'a> = (
    RegionalRuntime,
    Option<&'a dyn Fn() -> Result<RegionalRuntime, String>>,
);

/// What a standby that goes on serves with.
type Serving<'a> = (
    &'a AtomicBool,
    &'a AtomicBool,
    (
        &'a mut dyn FnMut(),
        &'a mut dyn FnMut(&RegionalRuntime, &Applied),
    ),
    Option<&'a Path>,
    &'a dyn Fn() -> Option<Cover>,
);

/// What the standby holds of its feed, and what it serves with; neither for one with no feed.
fn parts<'a>(own: Option<Own<'a>>) -> (Option<Held<'a>>, Option<Serving<'a>>) {
    let Some(own) = own else {
        return (None, None);
    };
    let held = Held {
        feed: own.feed,
        at: own.at,
        told: None,
        cutoffs: VecDeque::with_capacity(HELD_CUTOFFS),
        dropped: None,
    };
    let serving = (
        own.ordered,
        own.closed,
        (own.taken, own.shown),
        own.old_chain,
        own.cover,
    );
    (Some(held), Some(serving))
}

/// Takes the successor's name of the live log, for a standby with no seat.
fn succeed_without(seat: Option<&dyn Seat>, log: &Path, own_log: &Path) -> Result<(), String> {
    match seat {
        Some(_) => Ok(()),
        None => succeed(log, own_log),
    }
}

/// Whether the session it serves is to end: closed, or with a seat no longer its own.
fn closed_or_not_mine(closed: &AtomicBool, seat: Option<&dyn Seat>) -> bool {
    closed.load(Ordering::Acquire) || seat.is_some_and(|seat| seat.mine() != Ok(true))
}

fn stand_by_for(
    (mut runtime, fresh): Built<'_>,
    log: &Path,
    own_dir: &Path,
    own: Option<Own<'_>>,
    console: Option<Console<'_>>,
) -> Result<Followed, String> {
    // The entry audit chain of the live engine: the one a takeover carries, or beside its log.
    let chain = own.as_ref().and_then(|own| own.old_chain);
    let chain = chain.map_or_else(|| log.with_file_name(ENTRY_AUDIT_FILE), Path::to_path_buf);
    let seated = own.as_ref().and_then(Seated::of);
    let seat = seated.as_ref().map(|seated| seated.seat);
    let (mut held, serving) = parts(own);
    let own_log = own_dir.join(LOG_FILE);
    let entries = console.is_some();
    let side = || {
        let mut side = InputSide::in_dir(own_dir);
        if entries {
            side.entry_audit_path = Some(own_dir.join(ENTRY_AUDIT_FILE));
        }
        side
    };
    let fresh = fresh.map(|fresh| {
        let console = console.as_ref();
        move || {
            let mut runtime = Box::new(fresh()?);
            if let Some(console) = console {
                console.enable(&mut runtime)?;
            }
            Ok::<_, String>(runtime)
        }
    });
    // Made once, for the first that puts a file in it.
    let dir = Cell::new(false);
    let made = || {
        if dir.replace(true) {
            return Ok(());
        }
        std::fs::create_dir(own_dir).map_err(|e| format!("the standby's directory: {e}"))
    };
    let wanted = fresh.as_ref().map(|fresh| Wanted {
        dir: &made,
        log,
        own: &own_log,
        fresh,
        side: &side,
        chain: &chain,
    });
    let copy = |adaptation, header: Option<NextHeader>, held: Option<&Prefix>| {
        if let Some(header) = header {
            return FileLog::create_later(&own_log, adaptation, &header, held);
        }
        made()?;
        let mut copy = FileLog::create(&own_log, adaptation)?;
        *copy.side_mut() = side();
        Ok(copy)
    };
    let followed = follow_out(
        &mut runtime,
        log,
        wanted.as_ref(),
        copy,
        held.as_mut(),
        seated.as_ref(),
    );
    let (mut copy, mut reached) = followed?;
    let (carried, end) = (reached.carried, reached.end);
    let ordered = serving
        .as_ref()
        .is_some_and(|(ordered, ..)| ordered.load(Ordering::Acquire));
    let (has_feed, mut feed_lost) = (held.is_some(), false);
    let mut chain = crate::entry_chain_start::Carried::default();
    let going = held
        .as_mut()
        .zip(serving)
        .filter(|_| goes_on(end, reached.in_step, ordered));
    let (took_over, own) = match going {
        Some((held, (_, closed, (taken, shown), old_chain, cover))) => {
            if console.is_some() && !crate::runtime::regional_defers_entries(&runtime) {
                return Err(NO_ENTRIES.into());
            }
            // Only here: one with no feed that took the name would keep it from one that has a feed.
            succeed_without(seat, log, &own_log)?;
            taken();
            // It serves: what a later standby needs of the folder before is now brought here.
            if let Some((file, state)) = reached.from.zip(reached.state.take()) {
                copy.bring_state(state, file.0);
            }
            let mut newest = Newest {
                taken: Instant::now(),
                out: false,
            };
            let newer = Cell::new(false);
            let mut shown = |runtime: &RegionalRuntime, applied: &Applied| {
                if newest.shows(newer.get()) {
                    shown(runtime, applied);
                }
            };
            let beside = log.with_file_name(ENTRY_AUDIT_FILE);
            let old_chain = old_chain.or(console.is_some().then_some(beside.as_path()));
            let last = carried.last_receipt_ns;
            feed_lost = held.dropped > last;
            chain = reached.begin(old_chain, &mut runtime, &mut copy, feed_lost)?;
            record_order_past(seat, &mut runtime, &mut copy, carried.last_stamp);
            let watch = reached.watch();
            let closed = || closed_or_not_mine(closed, seat);
            let (cutoffs, own) = match console {
                Some(console) => {
                    let served = console.go_on(runtime, copy, own_dir, carried.console)?;
                    let mut next = |wait| match held.next_within(last, wait) {
                        _ if closed() => Next::Ended,
                        Next::Cutoff(batch) => {
                            newer.set(held.newer_held());
                            Next::Cutoff(batch)
                        }
                        next => next,
                    };
                    served.watched_by(watch).run(&mut next, &mut shown, cover)?
                }
                None => {
                    let next = || {
                        let batch = held.next_after(last).filter(|_| !closed());
                        newer.set(held.newer_held());
                        batch
                    };
                    let cutoffs = serve(&mut runtime, &mut copy, watch, next, &mut shown, cover);
                    (cutoffs, copy.finish())
                }
            };
            (Some(cutoffs), own)
        }
        None => (None, copy.finish()),
    };
    Ok(Followed {
        records: carried.records,
        cutoffs: carried.cutoffs,
        last_state: carried.last_state,
        stopped: (end == Some(End::Stopped)).then(|| known(log).unwrap_or_default()),
        engine_gone: end == Some(End::EngineGone),
        has_feed,
        ordered,
        took_over,
        feed_lost,
        chain,
        own,
        weather_missing: reached.weather_missing,
        from: reached.from,
        said: reached.said,
    })
}

/// Follows the live log as [`stand_by`] does, with no feed of its own to go on with.
pub fn follow(runtime: RegionalRuntime, log: &Path, own_dir: &Path) -> Result<Followed, String> {
    stand_by(runtime, log, own_dir, None)
}

/// Tests: the time since a takeover set by hand, on the thread that sets it.
#[cfg(test)]
pub(crate) mod test_clock {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    thread_local! {
        static STEP: Cell<Option<Duration>> = const { Cell::new(None) };
        static PASSED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    /// From now on each look at the time finds `step` more of it gone, whatever the clock says.
    pub(crate) fn each_look_takes(step: Duration) {
        STEP.set(Some(step));
    }

    pub(super) fn since(taken: Instant) -> Duration {
        let Some(step) = STEP.get() else {
            return taken.elapsed();
        };
        PASSED.set(PASSED.get() + step);
        PASSED.get()
    }
}

#[cfg(test)]
#[path = "standby_tests.rs"]
mod tests;
