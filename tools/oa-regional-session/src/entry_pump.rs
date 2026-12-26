//! The live session's side of the deferred entry chain (OA-REG-116). Shell.
//!
//! After each input the rows the step queued in the outbox go to the writer thread as one item,
//! behind the input's own record, so no audit record is written before the input it follows. That is
//! the order of the writes: the chain is synced with its rows and the log at the next cutoff, so in
//! a process that dies the input is there with its row, and after a power loss the row can be on
//! the chain without its input. A row alone says "requested" and nothing of the outcome. The
//! writer appends them in order and publishes what each came to. When the input log's writer
//! cannot take them (the log stopped, or an item on it has run for its limit) a fresh thread that
//! does nothing but append rows takes them instead (`entry_chain_writer`); at most two threads that
//! have not returned are left behind. Both writers append a row the same way, through
//! `entry_audit::append_rows`: the path's slot is taken first, and only then are the rows checked
//! (is its writer still wanted, has it a result), its position read, the record written and synced
//! and its result published, before the slot is freed. A row is therefore either published or
//! still inside the call that holds the path, and a result of `None` always means the record is
//! not on the chain (the append was rolled back, or the chain is stopped), so nothing is ever
//! looked for on the chain afterwards. Before the next input the session reads what the writers
//! published: it logs the inputs that follow from it (`ChainFlush` when rows are written,
//! `EntryRefuse` when an entry's time is up or no writer can be had, `EntryApply` when an entry's
//! flush is on disk) and applies them, in that order, through the same function a replay applies
//! them with. The step makes no call on the chain's file and no wait on a writer at any of these
//! points. The lock order is the path's slot, then the progress; neither is held by the step
//! across a file call.

use super::*;
use crate::entry_pending::{EntryState, ENTRY_RECORD_LIMIT_NS, MAX_PENDING_ENTRIES};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Why an entry is refused when its record was not written in time.
pub(crate) const NOT_RECORDED_IN_TIME: &str =
    "the entry was not recorded in time; REPORT TO TECHNICIAN";

/// Why an entry is refused when the writer was given up: the disk did not answer.
pub(crate) const WRITER_GIVEN_UP: &str =
    "the disk did not answer; the entry was not recorded; REPORT TO TECHNICIAN";

/// Why an entry that a restart found waiting is refused.
pub(crate) const RESTARTED: &str = "the session restarted before the entry was recorded";

/// How long the fresh writer waits before it is handed rows it left because the chain was busy.
pub(crate) const CHAIN_RETRY: Duration = Duration::from_millis(200);

/// The shortest wait for the entries: a deadline already past when no input is due is looked at
/// again after this, so a loop never spins on it.
const MIN_ENTRY_WAIT: Duration = Duration::from_millis(1);

/// Results kept for the loop to show: twice the entries that can wait, since one pass of the loop
/// may find every waiting entry resolved and the same pass admit as many again. A loop that takes
/// them each pass never reaches it; a session no loop serves drops the oldest.
const MAX_RESOLUTIONS: usize = MAX_PENDING_ENTRIES * 2;

/// Rows one flush takes: the width of its lost mask.
const FLUSH_MAX: usize = 64;

/// Rows one write and one sync put on the chain at the most: as many as a flush takes, so the
/// batches of a burst are no more than its flushes. What a batch holds while it is written is the
/// bytes of its records, about 300 each for a row that fits the outbox.
const BATCH_ROWS: usize = FLUSH_MAX;

/// What the writer has done with the rows it was handed, by absolute row number.
// A7.2: cold struct, size guard waived; one per log.
struct Progress {
    /// The chain position after the last row the writer appended.
    expected: oa_audit_core::Checkpoint,
    /// The absolute number of `results[0]`.
    base: u64,
    /// `None` until the writer has tried the row, then the checkpoint it reached or `None` for a
    /// row it could not write.
    results: Vec<Option<Option<oa_audit_core::Checkpoint>>>,
    /// The absolute number after the last row whose loss tally was counted, so that a row handed
    /// over twice (to a fresh writer after the first was given up) counts it once.
    tallied: u64,
    /// Rung when a row gets its result, so the loop that serves the session looks at once.
    wake: Arc<crate::loop_wake::LoopWake>,
}

/// The pump of a session that defers entries. A7.2: cold struct; one per log.
pub(super) struct EntryPump {
    progress: Arc<Mutex<Progress>>,
    path: std::path::PathBuf,
    /// The next row number to hand to the writer.
    submitted: u64,
    /// The cutoff of the flush last logged: while it is not on disk no other is made, and the rows
    /// that get their results meanwhile are taken by the next.
    flushing: Option<u64>,
    /// When each admitted entry was first seen, for its time limit.
    ages: Vec<(u64, Instant)>,
    /// Entries recorded by a flush whose cutoff number must be durable before they take effect.
    awaiting: Vec<Recorded>,
    /// Tests: for each entry applied, the records durable at that moment and the records the log
    /// held when its flush was written.
    #[cfg(test)]
    trail: Vec<(u64, u64, u64)>,
    /// Tests: the reason of each entry refused by an input of its own.
    #[cfg(test)]
    refusals: Vec<String>,
    /// How long an entry may wait for its record.
    limit: Duration,
    /// How long a call on the fresh writer may run before the thread is given up.
    call_limit: Duration,
    /// Whether an entry was applied or refused since the last [`SessionLog::take_resolved`].
    resolved: bool,
    /// What each entry applied or refused since the last [`SessionLog::take_resolutions`] came to,
    /// oldest first: its ticket and the text of its result. Display only: nothing reads it for a
    /// decision, and it is bounded by [`MAX_RESOLUTIONS`] (the oldest is dropped past it).
    resolutions: Vec<(u64, String)>,
    /// The receipts of the sign-ins that took effect after waiting, with the ticket each had, for
    /// the console that saves the outgoing controller's preferences. Bounded as `resolutions`.
    done: Vec<(u64, Box<crate::signin::SignInReceipt>)>,
    /// Set when the rows were taken from the input log's writer: the item it holds does nothing more.
    primary_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// The fresh writer thread, once the input log's cannot take the rows.
    fresh: Option<crate::entry_chain_writer::ChainThread>,
    /// Fresh writers that were given up, counted while their thread has not returned.
    retired: Vec<Arc<crate::entry_chain_writer::ChainShared>>,
    /// When the unwritten rows were last handed to the fresh writer.
    last_try: Option<Instant>,
    /// Whether no writer can be had: too many threads have not returned.
    exhausted: bool,
    /// Whether the rows are the fresh writer's.
    on_fresh: bool,
    /// Tests: the fresh writer threads started.
    #[cfg(test)]
    started: usize,
}

impl EntryPump {
    fn new(
        path: std::path::PathBuf,
        at: oa_audit_core::Checkpoint,
        base: u64,
        wake: Arc<crate::loop_wake::LoopWake>,
    ) -> Self {
        Self {
            progress: Arc::new(Mutex::new(Progress {
                expected: at,
                base,
                results: Vec::with_capacity(crate::entry_pending::MAX_OUTBOX),
                tallied: base,
                wake,
            })),
            path,
            submitted: base,
            flushing: None,
            ages: Vec::with_capacity(MAX_PENDING_ENTRIES),
            awaiting: Vec::with_capacity(MAX_PENDING_ENTRIES),
            #[cfg(test)]
            trail: Vec::new(),
            #[cfg(test)]
            refusals: Vec::new(),
            limit: Duration::from_nanos(u64::try_from(ENTRY_RECORD_LIMIT_NS).unwrap_or(u64::MAX)),
            call_limit: Duration::from_nanos(
                u64::try_from(ENTRY_RECORD_LIMIT_NS).unwrap_or(u64::MAX),
            ),
            resolved: false,
            resolutions: Vec::with_capacity(MAX_RESOLUTIONS),
            done: Vec::with_capacity(MAX_RESOLUTIONS),
            primary_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fresh: None,
            retired: Vec::with_capacity(crate::entry_chain_writer::MAX_HUNG_THREADS),
            last_try: None,
            exhausted: false,
            on_fresh: false,
            #[cfg(test)]
            started: 0,
        }
    }

    /// The absolute number of the first row with no result.
    fn first_unset(&self) -> u64 {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .first_unset()
    }

    /// Rows from the first not flushed that the writer has tried, in order, up to a flush.
    fn ready(&self) -> Vec<Option<oa_audit_core::Checkpoint>> {
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress
            .results
            .iter()
            .take(FLUSH_MAX)
            .map_while(|result| *result)
            .collect()
    }
}

impl Progress {
    /// The result of the row, taken only if it has none: a thread that was given up and returns
    /// late finds the row done and changes nothing.
    fn set(&mut self, abs: u64, result: Option<oa_audit_core::Checkpoint>) {
        let Some(at) = abs
            .checked_sub(self.base)
            .and_then(|at| usize::try_from(at).ok())
        else {
            return;
        };
        if self.results.len() <= at {
            self.results.resize(at.saturating_add(1), None);
        }
        let Some(slot) = self.results.get_mut(at) else {
            return;
        };
        if slot.is_some() {
            return;
        }
        *slot = Some(result);
        if let Some(checkpoint) = result {
            self.expected = checkpoint;
        }
    }

    /// Whether the row has a result. A row before `base` had one, which a flush has taken: a job
    /// handed over before that flush may still hold the row, and writing it then would put it on
    /// the chain a second time and leave every row after it refused.
    fn is_set(&self, abs: u64) -> bool {
        let Some(at) = abs.checked_sub(self.base) else {
            return true;
        };
        usize::try_from(at)
            .ok()
            .and_then(|at| self.results.get(at))
            .is_some_and(Option::is_some)
    }

    /// Forgets the results of the rows before `flushed`, which a flush has taken.
    fn forget_before(&mut self, flushed: u64) {
        let drop = flushed.saturating_sub(self.base);
        let drop = usize::try_from(drop)
            .unwrap_or(usize::MAX)
            .min(self.results.len());
        self.results.drain(..drop);
        self.base = flushed;
    }

    /// The absolute number of the first row with no result.
    fn first_unset(&self) -> u64 {
        let at = self
            .results
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.results.len());
        self.base
            .saturating_add(u64::try_from(at).unwrap_or(u64::MAX))
    }

    /// Takes the loss tally of the row, once.
    fn take_tally(&mut self, abs: u64) -> bool {
        if self.tallied > abs {
            return false;
        }
        self.tallied = abs.saturating_add(1);
        true
    }
}

/// The rows of one item, as the outbox holds them.
type JobRows = Vec<crate::entry_pending::OutboxRow>;

/// Appends `rows` to the chain at `path`, in order, and publishes each result. It runs on a writer
/// thread; the step never calls it. The rows go in batches of [`BATCH_ROWS`], each one turn of
/// [`crate::entry_audit::append_rows`], with one write and one sync whatever it holds: rows are
/// skipped when `cancelled` says their thread was given up or when they have a result already, and
/// the loss tally that goes ahead of a row is counted once, with the slot held. A chain that
/// another call holds leaves the rows without a result, to be tried again, and ends the job so no
/// row is written out of order; a chain that cannot take a batch loses its rows. `call` is run
/// before each call on the disk. Returns whether the job ended on a busy chain.
fn run_rows(
    progress: &Mutex<Progress>,
    path: &std::path::Path,
    rows: JobRows,
    cancelled: &dyn Fn() -> bool,
    call: &dyn Fn(),
) -> bool {
    let mut left = rows.as_slice();
    while !left.is_empty() {
        // Only an early out: the check that counts is made inside the turn, with the path held.
        if cancelled() {
            return false;
        }
        // A row the chain can never take is tried alone, so it takes no other with it.
        let count = left
            .iter()
            .take(BATCH_ROWS)
            .take_while(|(_, row, _)| oa_audit_core::validate_event(&row.event()).is_ok())
            .count()
            .max(1);
        let (batch, rest) = left.split_at(count.min(left.len()));
        left = rest;
        let mut claim = || {
            if cancelled() {
                return None;
            }
            let mut progress = progress.lock().unwrap_or_else(PoisonError::into_inner);
            // The rows with a result come first: a batch is published whole, in order, and with
            // the path held, and the next begins at the first row that has none.
            let first = batch
                .iter()
                .position(|(abs, _, _)| !progress.is_set(*abs))?;
            let mut lost = Vec::new();
            for (at, (abs, _, tally)) in batch.iter().enumerate().skip(first) {
                if let Some(tally) = tally.filter(|_| progress.take_tally(*abs)) {
                    lost.push((at, (tally.lost, tally.first_ns, tally.last_ns)));
                }
            }
            Some(crate::entry_audit::RowsClaim {
                expected: progress.expected,
                first,
                lost,
            })
        };
        let mut publish =
            |claim: &crate::entry_audit::RowsClaim,
             results: &[Option<oa_audit_core::Checkpoint>]| {
                let from = batch.iter().skip(claim.first).map(|(abs, _, _)| *abs);
                publish(progress, from.zip(results.iter().copied()));
            };
        let mut turn = crate::entry_audit::RowsTurn {
            claim: &mut claim,
            publish: &mut publish,
            call,
        };
        if crate::entry_audit::append_rows(path, batch, &mut turn)
            == crate::entry_audit::RowOutcome::Busy
        {
            return true;
        }
    }
    false
}

/// Publishes the results of rows, all under one lock, and rings the wake once.
fn publish(
    progress: &Mutex<Progress>,
    results: impl Iterator<Item = (u64, Option<oa_audit_core::Checkpoint>)>,
) {
    let mut held = progress.lock().unwrap_or_else(PoisonError::into_inner);
    for (abs, result) in results {
        held.set(abs, result);
    }
    let wake = Arc::clone(&held.wake);
    drop(held);
    wake.ring();
}

/// The item for the input log's writer thread: the rows, behind the input's own record.
fn append_job(
    progress: Arc<Mutex<Progress>>,
    path: std::path::PathBuf,
    rows: JobRows,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    calls: crate::durable_sync::CallClock,
) -> SyncJob {
    Box::new(move || {
        // A chain another call holds is the fresh writer's to wait for: this item ends and the
        // rows without a result are handed over (the flag is read by the pump).
        let cancelled = || cancel.load(std::sync::atomic::Ordering::Acquire);
        if run_rows(&progress, &path, rows, &cancelled, &|| calls.begin()) {
            cancel.store(true, std::sync::atomic::Ordering::Release);
            // The pump moves the rows to the fresh writer when it next looks: ring it.
            let wake = Arc::clone(&progress.lock().unwrap_or_else(PoisonError::into_inner).wake);
            wake.ring();
        }
        Ok(())
    })
}

impl<W: Write> SessionLog<W> {
    /// Makes the pump when the runtime has begun to defer entries, and not while the session is being
    /// rebuilt: the old log holds the flushes and the outcomes, and the rows are written as its
    /// records say. Entries a restart found waiting are refused and their rows are looked for on the
    /// chain (see [`Self::inherit`]).
    fn ensure_pump(&mut self, runtime: &mut RegionalRuntime) {
        if self.pump.is_some() || self.rebuilding.is_some() {
            return;
        }
        let Some((path, at)) = crate::runtime::regional_entry_chain(runtime) else {
            return;
        };
        let Some(pending) = crate::runtime::regional_pending_entries(runtime) else {
            return;
        };
        let base = pending.flushed();
        let next = pending.next_abs();
        self.pump = Some(EntryPump::new(path, at, base, Arc::clone(&self.wake)));
        if next > base || !pending.is_empty() {
            self.inherit(runtime, next);
        }
        if let Some(pump) = self.pump.as_mut() {
            pump.submitted = next;
        }
    }

    /// What a restart found: entries that waited for a record are refused, because the session
    /// that admitted them is gone; the rows of the outbox are looked for on the chain, all of them
    /// ([`crate::entry_audit::landed_rows`]): one that is there, by its place in the hash chain and
    /// not its content alone, is taken as written, and one that is not as lost, so a record that
    /// landed is "recorded, not applied". One the crash cut short did not land, and is cut off first,
    /// or the chain would take no record behind it.
    fn inherit(&mut self, runtime: &mut RegionalRuntime, next: u64) {
        // A held command that was never checked is refused first: refusing the one ahead of it
        // would check it and queue a record for it, which a restart only refuses.
        let tickets: Vec<u64> = crate::runtime::regional_pending_entries(runtime)
            .map(|pending| {
                let admitted = || {
                    pending
                        .rows
                        .iter()
                        .filter(|row| row.state == EntryState::Admitted)
                };
                let unchecked = |row: &&crate::entry_pending::PendingEntry| {
                    matches!(&row.body, crate::entry_pending::Body::Held(held) if held.plan.is_none())
                };
                admitted()
                    .filter(unchecked)
                    .chain(admitted().filter(|row| !unchecked(row)))
                    .map(|row| row.ticket)
                    .collect()
            })
            .unwrap_or_default();
        for ticket in tickets {
            let input = LogInput::EntryRefuse {
                ticket,
                reason: RESTARTED.into(),
            };
            self.apply_settling(runtime, &input);
        }
        let Some((path, at)) = crate::runtime::regional_entry_chain(runtime) else {
            return;
        };
        crate::entry_chain_start::go_on(&path, at);
        let rows: JobRows = crate::runtime::regional_pending_entries(runtime)
            .map(|pending| {
                pending
                    .rows_from(pending.flushed())
                    .take_while(|(abs, _)| *abs < next)
                    .map(|(abs, row)| (abs, row.clone(), pending.tally_for(abs)))
                    .collect()
            })
            .unwrap_or_default();
        let landed = crate::entry_audit::landed_rows(&path, at, &rows);
        for receipts in landed.chunks(FLUSH_MAX) {
            let mut lost = 0u64;
            for (i, receipt) in receipts.iter().enumerate() {
                if receipt.is_none() {
                    lost |= 1 << i;
                }
            }
            let records = u32::try_from(receipts.len()).unwrap_or(u32::MAX);
            crate::runtime::regional_note_receipts(runtime, receipts.to_vec());
            self.apply_settling(runtime, &LogInput::ChainFlush { records, lost });
            // Entries these rows recorded are applied at once: the session that admitted them
            // showed nothing, and the record is on the chain.
            self.note_recorded(runtime, None);
        }
        // The rows after these follow the last that was found.
        if let (Some((_, at)), Some(pump)) = (
            crate::runtime::regional_entry_chain(runtime),
            self.pump.as_ref(),
        ) {
            pump.progress
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .expected = at;
        }
        // An entry whose record landed and was flushed before the restart takes effect now.
        while let Some(ticket) = self.next_recorded(runtime) {
            self.apply_settling(runtime, &LogInput::EntryApply { ticket });
        }
    }

    /// The oldest entry, when its record is on the chain and it has not yet taken effect.
    fn next_recorded(&self, runtime: &RegionalRuntime) -> Option<u64> {
        crate::runtime::regional_pending_entries(runtime)?
            .oldest()
            .filter(|entry| matches!(entry.state, EntryState::Recorded { .. }))
            .map(|entry| entry.ticket)
    }

    /// Logs and applies `input` as an input of the session, keeping its evidence for the caller
    /// to write before the input that follows.
    fn apply_settling(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) {
        #[cfg(test)]
        if let (LogInput::EntryRefuse { reason, .. }, Some(pump)) = (input, self.pump.as_mut()) {
            pump.refusals.push(reason.clone());
        }
        #[cfg(test)]
        if let LogInput::EntryApply { ticket } = input {
            let durable = self.writer.as_ref().map_or(u64::MAX, |w| w.durable().1);
            if let Some(pump) = self.pump.as_mut() {
                let flushed = pump
                    .awaiting
                    .iter()
                    .find(|(t, ..)| t == ticket)
                    .map_or(0, |(_, _, records, _)| *records);
                pump.trail.push((*ticket, durable, flushed));
            }
        }
        let records = self.log.records();
        let applied = if closes_cutoff(input) {
            self.apply_live_grouped_inner(runtime, input)
        } else {
            self.apply_live_sequential(runtime, input)
        };
        let resolution = match (input, &applied.evidence) {
            (
                LogInput::EntryApply { ticket } | LogInput::EntryRefuse { ticket, .. },
                Evidence::Done(text),
            ) => text
                .strip_prefix(&format!("entry {ticket} "))
                .map(|result| (*ticket, result.to_owned())),
            _ => None,
        };
        // An input a stopped log did not take has no record, and so no line in the evidence.
        if self.log.records() > records {
            self.notice_applied.push(applied.evidence);
        }
        // One the engine before left waiting is answered in its place among that engine's.
        let resolution = resolution.filter(|(t, result)| !runtime.settle_answer(*t, result));
        if let (Some(resolution), Some(pump)) = (resolution, self.pump.as_mut()) {
            if pump.resolutions.len() >= MAX_RESOLUTIONS {
                pump.resolutions.remove(0);
            }
            pump.resolutions.push(resolution);
        }
        // What the input resolved without saying so in its evidence: a record lost at a flush, a
        // held command refused by its check, a command taken whose record was lost.
        let any = self.collect_resolved(runtime);
        self.note_outcome(input, any);
        if let Some(pump) = self.pump.as_mut() {
            pump.resolved |= any
                || matches!(
                    input,
                    LogInput::EntryApply { .. } | LogInput::EntryRefuse { .. }
                );
        }
    }

    /// Takes what the input just applied resolved without saying so in its evidence (a held
    /// command refused because a command took effect after it, a record lost, a sign-in's receipt)
    /// into the pump's lists for the loop that shows the controller. Says whether there was any.
    fn collect_resolved(&mut self, runtime: &mut RegionalRuntime) -> bool {
        // In a rebuild there is no pump: what is resolved is left for the log's reader.
        if self.pump.is_none() {
            return false;
        }
        let mut extra = crate::runtime::regional_take_display(runtime);
        extra.retain(|(t, result)| !runtime.settle_answer(*t, result));
        let done = crate::runtime::regional_take_done(runtime);
        let any = !extra.is_empty() || !done.is_empty();
        if let Some(pump) = self.pump.as_mut() {
            for resolution in extra {
                if pump.resolutions.len() >= MAX_RESOLUTIONS {
                    pump.resolutions.remove(0);
                }
                pump.resolutions.push(resolution);
            }
            for receipt in done {
                if pump.done.len() >= MAX_RESOLUTIONS {
                    pump.done.remove(0);
                }
                pump.done.push(receipt);
            }
        }
        any
    }

    /// Hands the rows the last input queued to the writer, as one item behind the input's own
    /// record. When the input log's writer cannot take them (the log has stopped, or the writer
    /// was given up) they go to a fresh writer thread that does nothing else, and are handed over
    /// again until each has a result (see [`entry_chain_writer`]); a writer that cannot be had
    /// leaves the entries to be refused. The step makes no call on a file and no wait.
    pub(super) fn pump_entries(&mut self, runtime: &mut RegionalRuntime) {
        self.ensure_pump(runtime);
        // What the input just applied resolved without a settling input: a held command refused
        // because a command took effect after it.
        self.collect_resolved(runtime);
        let log_hung = self.writer.as_ref().is_some_and(SyncWriter::hung)
            || self
                .drained
                .as_ref()
                .is_some_and(|drained| drained.abandoned);
        let primary_ok = self.stop.is_none() && !self.writer_given_up();
        let has_writer = self.writer.is_some();
        // The writer was taken at the close (`drain_writer`): the session is ending, and nothing
        // is written by the caller then.
        let closed = !has_writer && self.drained.is_some();
        let call_running = self
            .writer
            .as_ref()
            .and_then(|writer| writer.call_running_for().map(|ran| (ran, writer.limit())));
        let Some(pump) = self.pump.as_mut() else {
            return;
        };
        // An item on the input log's writer that has run for the writer's own limit is a call the
        // disk has not answered: the rows are the fresh writer's from now on.
        let primary_ok = primary_ok
            && call_running.is_none_or(|(ran, limit)| ran < limit)
            // A job that met a chain another call holds says so by cancelling itself.
            && !pump.primary_cancel.load(std::sync::atomic::Ordering::Acquire);
        let Some(pending) = crate::runtime::regional_pending_entries(runtime) else {
            return;
        };
        let now = Instant::now();
        for row in &pending.rows {
            if !pump.ages.iter().any(|(ticket, _)| *ticket == row.ticket) {
                pump.ages.push((row.ticket, now));
            }
        }
        let next = pending.next_abs();
        let rows_from = |from: u64| -> JobRows {
            pending
                .rows_from(from)
                .map(|(abs, row)| (abs, row.clone(), pending.tally_for(abs)))
                .collect()
        };
        if closed {
            return;
        }
        if !has_writer {
            // A session that never had a writer thread writes its log on the caller too, so the
            // rows are written here as well. After the close (above) nothing is.
            let rows = rows_from(pump.submitted);
            pump.submitted = next;
            run_rows(&pump.progress, &pump.path, rows, &|| false, &|| {});
            return;
        }
        if primary_ok && !pump.on_fresh {
            let rows = rows_from(pump.submitted);
            if rows.is_empty() {
                return;
            }
            let Some(writer) = self.writer.as_mut() else {
                return;
            };
            let job = append_job(
                Arc::clone(&pump.progress),
                pump.path.clone(),
                rows,
                Arc::clone(&pump.primary_cancel),
                writer.call_clock(),
            );
            pump.submitted = next;
            if let Err(reason) = writer.submit_audit(job) {
                self.fail_writer(reason);
            }
            return;
        }
        // The input log's writer cannot take the rows: the item it holds does nothing more, and
        // the rows without a result are the fresh writer's.
        if !pump.on_fresh {
            pump.on_fresh = true;
            pump.primary_cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
        // The input log's writer counts as a thread that has not returned while it is on an item
        // that has run for its limit.
        let log_hung = log_hung || call_running.is_some_and(|(ran, limit)| ran >= limit);
        pump.serve_fresh(next, log_hung, &rows_from);
    }

    /// The next input the entries call for, if one is due now.
    fn next_entry_input(&mut self, runtime: &mut RegionalRuntime) -> Option<LogInput> {
        let stopped = self.stopped_log() || self.writer_given_up();
        let durable = match self.writer.as_ref() {
            Some(writer) => writer.durable().0,
            None => u64::MAX,
        };
        let failed = self
            .writer
            .as_ref()
            .is_some_and(|writer| writer.failure().is_some() || writer.write_failure().is_some());
        let pump = self.pump.as_ref()?;
        let pending = crate::runtime::regional_pending_entries(runtime)?;
        // An entry whose time is up is refused, oldest first, and so is every entry when no writer
        // can be had at all. One whose record is on the chain is refused at its time too when its
        // flush is not on disk; with the log stopped nothing can be waited for, and the chain's
        // own record, which is durable, is what the entry stands on.
        let exhausted = pump.exhausted;
        // A call on the chain that has run past the time a disk may take has not been answered: an
        // entry waiting for a record is refused now, not after the wait for a refusal that is certain.
        let chain_hung =
            crate::entry_audit::busy_for(&pump.path).is_some_and(|held| held >= pump.call_limit);
        let due = pending.rows.iter().find(|row| {
            let aged = pump
                .ages
                .iter()
                .find(|(ticket, _)| *ticket == row.ticket)
                .is_some_and(|(_, since)| since.elapsed() >= pump.limit);
            match row.state {
                EntryState::Admitted => aged || exhausted || chain_hung,
                EntryState::Recorded { .. } => {
                    aged && !pump.flushed(row.ticket, stopped, durable, self.other.as_deref())
                }
            }
        });
        if let Some(row) = due {
            let reason = if exhausted || chain_hung || pump.on_fresh {
                WRITER_GIVEN_UP
            } else {
                NOT_RECORDED_IN_TIME
            };
            return Some(LogInput::EntryRefuse {
                ticket: row.ticket,
                reason: reason.into(),
            });
        }
        // Rows the writer has tried are taken onto the chain, one flush at a time: while the last
        // is not on disk the rows wait for the next, so a burst costs the log a sync for each
        // [`FLUSH_MAX`] rows and not one for each row. A writer that failed finishes no flush, and
        // the log stops where it stands, so nothing is held for one.
        let ready = if !stopped && !failed && pump.flushing.is_some_and(|flush| durable < flush) {
            Vec::new()
        } else {
            pump.ready()
        };
        if !ready.is_empty() {
            let mut lost = 0u64;
            for (i, receipt) in ready.iter().enumerate() {
                if receipt.is_none() {
                    lost |= 1 << i;
                }
            }
            let records = u32::try_from(ready.len()).unwrap_or(u32::MAX);
            crate::runtime::regional_note_receipts(runtime, ready);
            return Some(LogInput::ChainFlush { records, lost });
        }
        // The oldest recorded entry takes effect once the flush that recorded it is on disk: an
        // entry is shown as accepted only when a restart would find it recorded.
        let entry = pending.oldest()?;
        if !matches!(entry.state, EntryState::Recorded { .. }) {
            return None;
        }
        if !pump.flushed(entry.ticket, stopped, durable, self.other.as_deref()) {
            return None;
        }
        Some(LogInput::EntryApply {
            ticket: entry.ticket,
        })
    }

    /// Whether the log has stopped: its records are no longer written, so nothing is waited for.
    fn stopped_log(&self) -> bool {
        self.stop.is_some()
    }

    /// Applies, in order, every input the entries call for now. Called before each input of the
    /// session; makes no wait. Returns whether any entry was applied or refused.
    pub(crate) fn settle_entries(&mut self, runtime: &mut RegionalRuntime) -> bool {
        self.ensure_pump(runtime);
        if self.pump.is_none() {
            return false;
        }
        for _ in 0..(MAX_PENDING_ENTRIES.saturating_mul(2).saturating_add(8)) {
            let Some(input) = self.next_entry_input(runtime) else {
                break;
            };
            self.last_cutoff = None;
            self.apply_settling(runtime, &input);
            if let LogInput::ChainFlush { .. } = input {
                let cutoff = self.last_cutoff;
                if let Some(pump) = self.pump.as_mut() {
                    pump.flushing = cutoff;
                }
                self.note_recorded(runtime, cutoff);
            }
        }
        // What the applied inputs queued goes to the writer behind them.
        self.pump_entries(runtime);
        self.take_resolved()
    }

    /// The entries the flush just recorded wait for its cutoff to be on disk.
    fn note_recorded(&mut self, runtime: &RegionalRuntime, cutoff: Option<u64>) {
        let at = (self.log.records(), self.log.position());
        let Some(pump) = self.pump.as_mut() else {
            return;
        };
        let Some(pending) = crate::runtime::regional_pending_entries(runtime) else {
            return;
        };
        pump.drain_flushed(pending, cutoff, at);
    }

    /// What each entry applied or refused since this was last called came to: its ticket and the
    /// text of its result (accepted, refused with the reason), oldest first. For the loop that
    /// shows the controller the row the entry's own record was waited for.
    pub fn take_resolutions(&mut self) -> Vec<(u64, String)> {
        self.pump
            .as_mut()
            .map(|pump| std::mem::take(&mut pump.resolutions))
            .unwrap_or_default()
    }

    /// The receipts of the sign-ins that took effect after waiting since this was last called,
    /// by ticket, oldest first.
    pub fn take_done(&mut self) -> Vec<(u64, Box<crate::signin::SignInReceipt>)> {
        self.pump
            .as_mut()
            .map(|pump| std::mem::take(&mut pump.done))
            .unwrap_or_default()
    }

    /// Whether an entry was applied or refused since this was last asked.
    pub fn take_resolved(&mut self) -> bool {
        self.pump
            .as_mut()
            .is_some_and(|pump| std::mem::take(&mut pump.resolved))
    }

    /// Whether an input is due for the entries now, so that a frame is wanted: the caller then
    /// applies a step, which settles them first.
    pub fn entries_due(&mut self, runtime: &mut RegionalRuntime) -> bool {
        self.ensure_pump(runtime);
        self.pump_entries(runtime);
        // The receipts noted for a flush that was not applied are dropped with the next note.
        self.next_entry_input(runtime).is_some()
    }

    /// The instant the entries next need a look whatever the writers do: the earliest of the time
    /// limit of an entry, the end of the wait for a chain call that has not returned (past which
    /// the entry is refused at once), the end of the time an item has to run on the input log's
    /// writer (past which the rows are the fresh writer's) and the retry of rows the fresh writer
    /// left on a busy chain. `None` when nothing waits. A writer's ring wakes the loop before this;
    /// this is the bound that is there when no ring comes.
    pub fn entry_deadline(&self, runtime: &RegionalRuntime) -> Option<Instant> {
        let pump = self.pump.as_ref()?;
        let pending = crate::runtime::regional_pending_entries(runtime)?;
        if pending.is_empty() && pending.outbox_len() == 0 {
            return None;
        }
        let now = Instant::now();
        let mut nearest: Option<Instant> = None;
        let mut note = |at: Instant| nearest = Some(nearest.map_or(at, |old| old.min(at)));
        for row in &pending.rows {
            match pump.ages.iter().find(|(ticket, _)| *ticket == row.ticket) {
                Some((_, since)) => note(since.checked_add(pump.limit).unwrap_or(now)),
                None => note(now),
            }
        }
        if let Some(held) = crate::entry_audit::busy_for(&pump.path) {
            if held < pump.call_limit {
                note(now + (pump.call_limit - held));
            }
        }
        if let Some((ran, limit)) = self
            .writer
            .as_ref()
            .and_then(|writer| writer.call_running_for().map(|ran| (ran, writer.limit())))
        {
            if ran < limit {
                note(now + (limit - ran));
            }
        }
        if let Some(fresh) = pump.fresh.as_ref().filter(|_| pending.outbox_len() > 0) {
            match fresh.running_for() {
                // A call that has not returned: the thread is given up at the limit.
                Some(ran) if ran < pump.call_limit => note(now + (pump.call_limit - ran)),
                Some(_) => note(now),
                // Idle: rows left on a busy chain are handed over again at the retry. Rows with a
                // result wait for a flush, and its cutoff rings.
                None => {
                    let unwritten = pump.first_unset() < pending.next_abs();
                    if let Some(at) = pump.last_try.filter(|_| unwritten) {
                        note(at + CHAIN_RETRY);
                    }
                }
            }
        }
        nearest
    }

    /// The wake the writers ring: a row result published, a cutoff durable, the log failed.
    pub fn wake(&self) -> Arc<crate::loop_wake::LoopWake> {
        Arc::clone(&self.wake)
    }

    /// Waits until an input is due for the entries or `cap` has passed, and says whether one is.
    /// The wait ends at the writers' ring or at the nearest deadline of the entries, whichever is
    /// first, so there is no polling sleep; a ring that is lost or early costs one look at the
    /// state. What was rung is taken before the state is read, so a ring after that is kept for
    /// the wait.
    pub fn wait_for_entries(&mut self, runtime: &mut RegionalRuntime, cap: Duration) -> bool {
        self.wake.take();
        if self.entries_due(runtime) {
            return true;
        }
        // A deadline that has passed without an input being due (a retry the fresh writer could
        // not take yet) is looked at again after the shortest wait, not in a spin.
        let wait = self
            .entry_deadline(runtime)
            .map_or(cap, |at| {
                at.saturating_duration_since(Instant::now()).min(cap)
            })
            .max(MIN_ENTRY_WAIT);
        self.wake.wait(wait);
        self.entries_due(runtime)
    }

    /// Whether any entry waits for its record or its effect.
    pub fn entries_waiting(&self, runtime: &RegionalRuntime) -> bool {
        crate::runtime::regional_pending_entries(runtime)
            .is_some_and(|pending| !pending.is_empty() || pending.outbox_len() > 0)
    }

    /// Tests: for each entry applied, the records durable then and the records the log held when
    /// its flush was written.
    #[cfg(test)]
    pub(crate) fn apply_trail(&self) -> Vec<(u64, u64, u64)> {
        self.pump
            .as_ref()
            .map(|pump| pump.trail.clone())
            .unwrap_or_default()
    }

    /// Tests: the rows are the fresh writer's from now on, as when the input log's writer cannot
    /// take them.
    #[cfg(test)]
    pub(crate) fn serve_from_fresh_writer(&mut self, runtime: &mut RegionalRuntime) {
        self.ensure_pump(runtime);
        if let Some(pump) = self.pump.as_mut() {
            pump.on_fresh = true;
            pump.primary_cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Tests: the reason of each entry refused by an input of its own, in order.
    #[cfg(test)]
    pub(crate) fn refusal_reasons(&self) -> Vec<String> {
        self.pump
            .as_ref()
            .map(|pump| pump.refusals.clone())
            .unwrap_or_default()
    }

    /// Tests: the fresh writer threads started so far.
    #[cfg(test)]
    pub(crate) fn chain_threads_started(&self) -> usize {
        self.pump.as_ref().map_or(0, |pump| pump.started)
    }

    /// Tests: a shorter limit on a call on the fresh writer.
    #[cfg(test)]
    pub(crate) fn set_chain_call_limit(&mut self, limit: Duration) {
        if let Some(pump) = self.pump.as_mut() {
            pump.call_limit = limit;
        }
    }

    /// Tests: a shorter limit than [`ENTRY_RECORD_LIMIT_NS`] on how long an entry waits.
    #[cfg(test)]
    pub(crate) fn set_entry_limit(&mut self, limit: Duration) {
        if let Some(pump) = self.pump.as_mut() {
            pump.limit = limit;
        }
    }
}

impl EntryPump {
    /// Keeps the fresh writer going: a thread whose job has run for the limit is given up (and
    /// counted while it has not returned), a new one is started when fewer than
    /// [`entry_chain_writer::MAX_HUNG_THREADS`] have not returned, and the rows without a result
    /// are handed over when it is idle, at once if they are new and after [`CHAIN_RETRY`] if they
    /// were handed over before and the chain was held by a call that has not returned.
    fn serve_fresh(&mut self, next: u64, log_hung: bool, rows_from: &dyn Fn(u64) -> JobRows) {
        use crate::entry_chain_writer::{ChainThread, MAX_HUNG_THREADS};
        if self
            .fresh
            .as_ref()
            .is_some_and(|fresh| fresh.stuck(self.call_limit))
        {
            if let Some(fresh) = self.fresh.take() {
                self.retired.push(fresh.abandon());
            }
        }
        self.retired.retain(|shared| shared.alive());
        let hung = usize::from(log_hung).saturating_add(self.retired.len());
        if self.fresh.is_none() {
            self.exhausted = hung >= MAX_HUNG_THREADS;
            if self.exhausted {
                return;
            }
            match ChainThread::start() {
                Ok(fresh) => {
                    #[cfg(test)]
                    {
                        self.started += 1;
                    }
                    self.fresh = Some(fresh);
                }
                Err(_) => {
                    self.exhausted = true;
                    return;
                }
            }
        }
        self.exhausted = false;
        let first = self.first_unset();
        let Some(fresh) = self.fresh.as_ref() else {
            return;
        };
        let new_rows = self.submitted < next;
        let retry_due = self.last_try.is_none_or(|at| at.elapsed() >= CHAIN_RETRY);
        if first >= next || !fresh.idle() || !(new_rows || retry_due) {
            return;
        }
        let rows = rows_from(first);
        let (progress, path, shared) = (
            Arc::clone(&self.progress),
            self.path.clone(),
            fresh.shared(),
        );
        let job = Box::new(move || {
            run_rows(&progress, &path, rows, &|| shared.cancelled(), &|| {
                shared.begin_call();
            });
        });
        if fresh.submit(job).is_ok() {
            self.submitted = next;
            self.last_try = Some(Instant::now());
        }
    }

    /// Drains the rows the last flush took and notes the entries it recorded with the cutoff
    /// their record must reach disk in.
    fn drain_flushed(
        &mut self,
        pending: &crate::entry_pending::PendingEntries,
        cutoff: Option<u64>,
        (records, end): (u64, u64),
    ) {
        // The pump's own copy of the base follows the table's: rows before `flushed` are gone.
        let flushed = pending.flushed();
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress.forget_before(flushed);
        drop_in(&mut self.awaiting, pending);
        for row in &pending.rows {
            if matches!(row.state, EntryState::Recorded { .. })
                && !self
                    .awaiting
                    .iter()
                    .any(|(ticket, ..)| *ticket == row.ticket)
            {
                self.awaiting.push((row.ticket, cutoff, records, end));
            }
        }
        self.ages
            .retain(|(ticket, _)| pending.rows.iter().any(|row| row.ticket == *ticket));
    }
}

impl EntryPump {
    /// Whether the flush that recorded the entry `ticket` is on disk for this session: on this disk, and,
    /// with a standby on another machine, on that one's too unless the engine serves alone. A stopped log has
    /// nothing to wait for here, and gives the other nothing.
    fn flushed(
        &self,
        ticket: u64,
        stopped: bool,
        durable: u64,
        other: Option<&crate::other_copy::OtherCopy>,
    ) -> bool {
        let noted = self.awaiting.iter().find(|(of, ..)| *of == ticket);
        let (cutoff, end) = noted.map_or((None, 0), |(_, cutoff, _, end)| (*cutoff, *end));
        (stopped || cutoff.is_none_or(|cutoff| durable >= cutoff))
            && other.is_none_or(|other| other.may_apply(end))
    }
}

/// An entry whose record is on the chain: its ticket, the cutoff that record reaches this disk in, and the
/// records and bytes the log then held.
type Recorded = (u64, Option<u64>, u64, u64);

/// Forgets the entries that are no longer waiting.
fn drop_in(awaiting: &mut Vec<Recorded>, pending: &crate::entry_pending::PendingEntries) {
    awaiting.retain(|(ticket, ..)| pending.rows.iter().any(|row| row.ticket == *ticket));
}

#[path = "log_behind.rs"]
mod log_behind;
#[path = "other_waits.rs"]
mod other_waits;

#[cfg(test)]
#[path = "entry_row_tests.rs"]
mod row_tests;
