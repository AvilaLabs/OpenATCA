//! Durable record of controller entries (shell, LS-603). Every accepted, refused, expired and
//! undone entry is appended to the `oa_audit_log` chain before it takes effect, the same way alert
//! controls are (see [`crate::alert_control`]). The chain is the one in [`AlertControlAudit`]: the
//! log file, the chain position the caller last saw and the principal registry.
//!
//! The record names the actor unit, not a person: per-person sign-on is later work. Until then
//! each record says `PRINCIPAL UNAUTHENTICATED` and the local unit stands in for the principal.

use crate::alert_control::AlertControlAudit;
use crate::positions::Acted;
use oa_audit_core::{Action, Event, PrincipalRegistry, Role};
use oa_display::interaction::{FlightIdentity, Intent, Prior, ENTRY_MESSAGES};
use std::fmt::Write as _;

/// Local development principals: unit 1 and unit 2 are principals 1 and 2, role `operate`.
const LOCAL_UNIT_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";

/// The text form of [`local_unit_registry`], which the input log carries.
pub fn local_unit_registry_text() -> &'static [u8] {
    LOCAL_UNIT_REGISTRY
}

/// [`local_unit_registry_text`] with a principal for each of `positions` positions, the two units
/// at the least.
pub fn unit_registry_text(positions: u32) -> Vec<u8> {
    let mut text = LOCAL_UNIT_REGISTRY.to_vec();
    for unit in 3..=positions {
        text.extend_from_slice(format!("{unit}\toperate\n").as_bytes());
    }
    text
}

/// [`unit_registry_text`] with the configure role for the position `supervisor`, who orders the
/// switch-over of a session that has one (OA-MIG-503).
pub(crate) fn supervised_registry_text(positions: u32, supervisor: Option<u32>) -> Vec<u8> {
    let text = unit_registry_text(positions);
    let Some(unit) = supervisor else { return text };
    let held = format!("\n{unit}\toperate\n");
    let given = format!("\n{unit}\tconfigure\n");
    String::from_utf8_lossy(&text)
        .replace(&held, &given)
        .into_bytes()
}

/// The registry of [`unit_registry_text`].
pub fn unit_registry(positions: u32) -> Result<PrincipalRegistry, String> {
    oa_audit_core::parse_principal_registry(&unit_registry_text(positions))
        .map_err(|error| format!("local unit registry: {error:?}"))
}

/// The registry for the two local development units.
pub fn local_unit_registry() -> Result<PrincipalRegistry, String> {
    oa_audit_core::parse_principal_registry(LOCAL_UNIT_REGISTRY)
        .map_err(|error| format!("local unit registry: {error:?}"))
}

/// What an inline append is refused with while the chain is deferred (see [`defer_chain`]).
pub(crate) const INLINE_WHILE_DEFERRED: &str =
    "an inline append on a deferred entry chain; REPORT TO TECHNICIAN";

/// The chains whose records go only through the outbox (OA-REG-116), by key. An append made inline
/// to one of them is an error, so the one path cannot be bypassed.
static DEFERRED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Paths that may be deferred at once, as many as the gap table holds. A session defers one chain
/// and a process runs one session; a test run holds a session for each test that defers, none
/// released, so a test build keeps room for them all.
#[cfg(not(test))]
const MAX_DEFERRED: usize = 64;
#[cfg(test)]
const MAX_DEFERRED: usize = 4096;

/// From now on the chain at `path` takes records only through [`append_queued`]. `false` when the
/// path has no key or the table is full.
pub(crate) fn defer_chain(path: &std::path::Path) -> bool {
    let Some(key) = cached_key(path) else {
        return false;
    };
    let mut deferred = DEFERRED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if deferred.contains(&key) {
        return true;
    }
    if deferred.len() >= MAX_DEFERRED {
        return false;
    }
    deferred.push(key);
    true
}

/// Whether the chain at `path` is deferred.
pub(crate) fn is_deferred(path: &std::path::Path) -> bool {
    let Some(key) = cached_key(path) else {
        return false;
    };
    DEFERRED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&key)
}

/// Appends one record to the chain at `path`. Every inline audit append in this crate goes through
/// here; a deferred chain refuses it ([`INLINE_WHILE_DEFERRED`]). In a test run it also holds the
/// read side of the spawn gate (see [`append_queued`]).
pub(crate) fn append_receipt(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    event: Event,
) -> Result<(oa_audit_core::Checkpoint, oa_audit_core::AuditReceipt), oa_audit_log::shell::LogError>
{
    if is_deferred(path) {
        return Err(io::Error::other(INLINE_WHILE_DEFERRED).into());
    }
    append_queued(path, expected, event)
}

/// The inline append, for a caller outside the crate and for the test that no one bypasses the
/// outbox: `Err` with [`INLINE_WHILE_DEFERRED`] while the chain is deferred.
pub fn append_inline_for_test(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    event: Event,
) -> Result<oa_audit_core::Checkpoint, String> {
    append_receipt(path, expected, event)
        .map(|(checkpoint, _)| checkpoint)
        .map_err(|error| format!("{error:?}"))
}

/// What a restart finds of `rows`, the rows of an outbox whose writer is gone, on the chain at
/// `path`, which stands at `expected`: for each row the position after its record, or `None` when it
/// is not there. The records after `expected` are gone through in order, each verified to follow the
/// one before it (its sequence and its place in the hash chain) and then compared by its content.
/// The writer puts rows on in order and marks a gap ahead of the row that follows a loss, so rows
/// are passed over only behind such a marker; the walk ends at the chain's end, at a torn record and
/// at a record that is none of the rows.
///
/// The path's account is left as the writer would have left it: at the length of the last row found,
/// and with the rows after it, which are lost, counted in the gap that the next record will mark. Both
/// are what the next append is checked against, so that the session goes on with its chain.
pub(crate) fn landed_rows(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    rows: &[crate::entry_pending::OutboxRow],
) -> Vec<Option<oa_audit_core::Checkpoint>> {
    let mut landed = vec![None; rows.len()];
    let Some(key) = cached_key(path) else {
        UNCOUNTED_LOSSES.fetch_add(rows.len() as u64, std::sync::atomic::Ordering::Relaxed);
        return landed;
    };
    let Ok(mut slot) = take_slot(&key, file_identity(path), false) else {
        UNCOUNTED_LOSSES.fetch_add(rows.len() as u64, std::sync::atomic::Ordering::Relaxed);
        return landed;
    };
    let mut next = 0;
    if let Some((mut file, mut at)) = open_at(path, expected, slot.gap.length()) {
        while let Some((passed, reached)) = next_landed(&mut file, at, rows.get(next..)) {
            at = reached;
            next = next.saturating_add(passed);
            if let Some(found) = landed.get_mut(next) {
                *found = Some(at.checkpoint);
            }
            slot.gap = oa_audit_log::shell::Gap::resumed_at(at.bytes);
            slot.lost_total = slot.lost_total.saturating_add(passed as u64);
            next = next.saturating_add(1);
        }
    }
    for (_, row, tally) in rows.iter().skip(next) {
        if let Some(tally) = tally {
            slot.gap
                .account_lost(tally.lost, tally.first_ns, tally.last_ns);
            slot.lost_total = slot.lost_total.saturating_add(tally.lost);
        }
        slot.gap.account_lost(1, row.time_ns(), row.time_ns());
        slot.lost_total = slot.lost_total.saturating_add(1);
        slot.last_event = Some(*row.event());
    }
    put_slot(key, slot);
    landed
}

/// The next record of the chain after `at` that is one of `rows`, a gap marker ahead of it passed over:
/// how many of the rows were lost before it, and the position after it. `None` at the chain's end, at a
/// torn record and at a record that is none of them, or is one with rows missing ahead of it and no
/// marker that says so.
pub(crate) fn next_landed(
    file: &mut std::fs::File,
    mut at: oa_audit_log::shell::Verified,
    rows: Option<&[crate::entry_pending::OutboxRow]>,
) -> Option<(usize, oa_audit_log::shell::Verified)> {
    let rows = rows.filter(|rows| !rows.is_empty())?;
    let mut marked = false;
    while let Ok(Some((record, reached))) = record_after(file, at) {
        at = reached;
        if record.event.action == Action::ChainGap {
            marked = true;
            continue;
        }
        let passed = rows
            .iter()
            .position(|(_, row, _)| *row.event() == record.event)?;
        return (passed == 0 || marked).then_some((passed, at));
    }
    None
}

/// The chain at `path` open at `expected`, by its `length` there when this process knows it. A
/// restarted process that has written nothing to the chain does not, and one that the replay left at
/// another length is wrong: the chain is then walked from its start. `None` when the chain does not
/// hold `expected`.
pub(crate) fn open_at(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    length: Option<u64>,
) -> Option<(std::fs::File, oa_audit_log::shell::Verified)> {
    use oa_audit_log::shell::{verify_from, Verified};
    let (mut file, _) = oa_sealed::open_regular(path).ok()?;
    let known = length.filter(|_| expected.count > 0).and_then(|bytes| {
        let start = Verified {
            checkpoint: expected,
            bytes,
        };
        verify_from(&mut file, start, expected, Some(0), &mut |_| {}).ok()
    });
    let at = match known {
        Some(at) => at,
        None => verify_from(
            &mut file,
            Verified::genesis(),
            expected,
            Some(expected.count),
            &mut |_| {},
        )
        .ok()?,
    };
    (at.checkpoint == expected).then_some((file, at))
}

/// Gives `visit` every record of the chain at `path`, in order, up to its end or a torn record.
/// `Err` says why when the chain cannot be read, does not hold `expected`, or has a whole record of a
/// later program; what was visited is then not to be used. A record's sequence says whether it is
/// after `expected`.
pub(crate) fn walk_chain(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    visit: &mut dyn FnMut(oa_audit_core::Record),
) -> Result<(), String> {
    use oa_audit_log::shell::{verify_from, Verified};
    let elsewhere = || "does not go on from where the log ends".to_owned();
    let unknown = |error: &oa_audit_log::shell::LogError| {
        oa_audit_log::sessions::unknown_kind(error)
            .map(|text| format!("cannot be read to its end: {text}"))
    };
    let (mut file, _) = oa_sealed::open_regular(path).map_err(|_| elsewhere())?;
    let mut at = verify_from(
        &mut file,
        Verified::genesis(),
        expected,
        Some(expected.count),
        &mut |record| visit(record),
    )
    .map_err(|error| unknown(&error).unwrap_or_else(elsewhere))?;
    if at.checkpoint != expected {
        return Err(elsewhere());
    }
    loop {
        match record_after(&mut file, at) {
            Ok(Some((record, reached))) => {
                at = reached;
                visit(record);
            }
            Ok(None) => return Ok(()),
            // A torn record is where the chain ends; one of a later program is not.
            Err(error) => return unknown(&error).map_or(Ok(()), Err),
        }
    }
}

/// The record after `at`, when it is whole and follows it, and the position after it.
pub(crate) fn record_after(
    file: &mut std::fs::File,
    at: oa_audit_log::shell::Verified,
) -> Result<
    Option<(oa_audit_core::Record, oa_audit_log::shell::Verified)>,
    oa_audit_log::shell::LogError,
> {
    let mut found = None;
    let reached = oa_audit_log::shell::verify_from(
        file,
        at,
        oa_audit_core::Checkpoint {
            count: at.checkpoint.count.saturating_add(1),
            tail: [0; 32],
        },
        Some(1),
        &mut |record| found = Some(record),
    )?;
    Ok(found.map(|record| (record, reached)))
}

/// Counts `count` entries, from `first_ns` to `last_ns`, that the outbox had no room for, in the
/// gap of the chain at `path`: the next record appended is preceded by the marker. `false` when
/// the path has no slot to count them in.
pub(crate) fn note_lost(path: &std::path::Path, count: u64, first_ns: u64, last_ns: u64) -> bool {
    let Some(key) = cached_key(path) else {
        UNCOUNTED_LOSSES.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
        return false;
    };
    let identity = file_identity(path);
    // A path another call is writing keeps its slot until that call puts it back: the losses are
    // counted in the process's total and the caller is told. The list of those paths stays locked
    // until the count is in the slot: a call that took the path in between would have a copy
    // without it, and put that back over it. The locks are taken in the order [`take_slot`] does.
    let paths = BUSY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let busy = paths.iter().any(|(held, _)| *held == key);
    #[cfg(test)]
    row_hook(path, "note-lost");
    let mut gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = gap_slot(&mut gaps, key, identity, false, MAX_GAP_PATHS).filter(|_| !busy);
    let Some(slot) = slot else {
        UNCOUNTED_LOSSES.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
        return false;
    };
    slot.gap.account_lost(count, first_ns, last_ns);
    slot.lost_total = slot.lost_total.saturating_add(count);
    true
}

/// Appends one record of the outbox to the chain at `path`: the replay's append at the log
/// position where the live writer's receipt was applied, and any other append that is not a row
/// of the live outbox (a live row goes through [`append_rows`]). In a test run it also holds the
/// read side of the spawn gate, so a test that starts a child process (see
/// `probe_cycle::test_support`) never starts it while another test holds the log open: a child
/// made by `fork` carries a copy of every open descriptor until it execs, and the copy keeps the
/// log's lock held, so the next append would meet "audit log is locked".
pub(crate) fn append_queued(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    event: Event,
) -> Result<(oa_audit_core::Checkpoint, oa_audit_core::AuditReceipt), oa_audit_log::shell::LogError>
{
    let Some(key) = cached_key(path) else {
        UNCOUNTED_LOSSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Err(io::Error::other(KEY_REFUSED).into());
    };
    let new_file = expected.count == 0 && file_is_new(path);
    let mut mine = match take_slot(&key, file_identity(path), new_file) {
        Ok(slot) => slot,
        Err(refused) => {
            UNCOUNTED_LOSSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(io::Error::other(refused.text()).into());
        }
    };
    let result = append_in_slot(path, &mut mine, expected, event);
    put_slot(key, mine);
    result
}

/// What a batch of rows of the live outbox needs to know once it holds its path, and how it is told
/// what became of them: see [`append_rows`].
pub(crate) struct RowsTurn<'a> {
    /// Called with the path held: `None` when no row is to be written (the thread was given up, or
    /// each has a result already); otherwise what is still to be written and where.
    pub claim: &'a mut dyn FnMut() -> Option<RowsClaim>,
    /// Called with the path still held, with the claim and a result for each row it named: `Some`
    /// with the position after the record when the record is on the chain and synced, `None` when
    /// it is not (the append was rolled back, or the chain is stopped).
    pub publish: &'a mut dyn FnMut(&RowsClaim, &[Option<oa_audit_core::Checkpoint>]),
    /// Called before each call on the disk, so the owner of the thread times one call.
    pub call: &'a dyn Fn(),
}

/// What [`RowsTurn::claim`] gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowsClaim {
    pub expected: oa_audit_core::Checkpoint,
    /// The first row of the batch that has no result: it and the rows after it are to be written.
    pub first: usize,
    /// Entries lost ahead of a row, if this is the first time they are counted: the row, how many,
    /// and the times of the first and last.
    pub lost: Vec<(usize, (u64, u64, u64))>,
}

/// What a turn on a batch of rows came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowOutcome {
    /// The rows were written and their results published, or were not to be written and nothing
    /// changed.
    Done,
    /// Another call has held the path for [`BUSY_WAIT`]: the rows have no result and are tried
    /// again.
    Busy,
}

/// `rows`, one critical section, one write and one sync. Takes the path's slot, and only
/// then asks `turn.claim`, appends, calls `turn.publish`, and frees the slot. Every writer of the
/// rows of the live outbox (the input log's writer thread and a fresh one) goes through here, so a
/// row of this process is either published or its call still holds the path: a record is never on
/// the chain with no result for it, and no second call can read the chain's position between a
/// write and its publication. A path held by a call that does not return keeps every other writer
/// out for as long as the call does, as the file's own lock does; they wait [`BUSY_WAIT`] and are
/// told [`RowOutcome::Busy`]. The rows stand or fall together (see
/// [`oa_audit_log::shell::append_batch_resuming`]).
pub(crate) fn append_rows(
    path: &std::path::Path,
    rows: &[crate::entry_pending::OutboxRow],
    turn: &mut RowsTurn<'_>,
) -> RowOutcome {
    let Some(key) = cached_key(path) else {
        // No path to hold: no other call can write it either.
        return refuse_rows(rows, turn);
    };
    let new_file = file_is_new(path);
    let mut mine = match take_slot(&key, file_identity(path), new_file) {
        Ok(slot) => slot,
        Err(SlotRefused::Busy) => return RowOutcome::Busy,
        Err(SlotRefused::Full) => return refuse_rows(rows, turn),
    };
    #[cfg(test)]
    row_hook(path, "before-claim");
    if let Some(claim) = (turn.claim)() {
        #[cfg(test)]
        row_hook(path, "held");
        let results = append_batch_in_slot(path, &key, &mut mine, &claim, rows, turn.call);
        (turn.publish)(&claim, &results);
        #[cfg(test)]
        row_hook(path, "published");
    }
    put_slot(key, mine);
    RowOutcome::Done
}

/// The rows cannot be written: each that has no result is lost.
fn refuse_rows(rows: &[crate::entry_pending::OutboxRow], turn: &mut RowsTurn<'_>) -> RowOutcome {
    if let Some(claim) = (turn.claim)() {
        let rows = rows.len().saturating_sub(claim.first);
        UNCOUNTED_LOSSES.fetch_add(rows as u64, std::sync::atomic::Ordering::Relaxed);
        (turn.publish)(&claim, &vec![None; rows]);
    }
    RowOutcome::Done
}

/// The rows of `claim` appended as one batch, with the slot of their path held by the caller: a
/// result for each.
fn append_batch_in_slot(
    path: &std::path::Path,
    key: &std::path::Path,
    slot: &mut GapSlot,
    claim: &RowsClaim,
    rows: &[crate::entry_pending::OutboxRow],
    call: &dyn Fn(),
) -> Vec<Option<oa_audit_core::Checkpoint>> {
    let ahead = claim
        .lost
        .iter()
        .fold(0u64, |sum, (_, (lost, _, _))| sum.saturating_add(*lost));
    slot.lost_total = slot.lost_total.saturating_add(ahead);
    let before = slot.gap.lost().saturating_add(ahead);
    let appending = std::time::Instant::now();
    let call = || {
        note_call(key);
        call();
    };
    call();
    // The path is held (busy) across a call that does not return, as the file's own lock is; the
    // spawn gate of the tests is not, or a test that starts a process would wait for it for ever.
    crate::step_io::stall_point(path, "audit-write");
    #[cfg(test)]
    let _no_spawn = (!is_ungated(path)).then(|| {
        crate::probe_cycle::test_support::SPAWN_GATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let written = rows.len().saturating_sub(claim.first);
    let entries = || -> Box<dyn Iterator<Item = oa_audit_log::shell::BatchEntry> + '_> {
        let rows = rows.iter().enumerate().skip(claim.first);
        Box::new(rows.map(|(at, (_, row, _))| {
            let lost = claim.lost.iter().find(|(row, _)| *row == at);
            oa_audit_log::shell::BatchEntry {
                event: row.event(),
                lost: lost.map(|(_, lost)| *lost),
            }
        }))
    };
    let result = oa_audit_log::shell::append_batch_resuming(
        path,
        claim.expected,
        &entries,
        &mut slot.gap,
        &call,
    );
    crate::wait_split::note_audit(crate::wait_split::since_ns(appending));
    note_appended(path, slot, before, written as u64, &result, &|| {
        rows.last().map(|(_, row, _)| *row.event())
    });
    match result {
        Ok(reached) => reached.into_iter().map(Some).collect(),
        Err(_) => vec![None; written],
    }
}

/// The append, with the slot of its path held by the caller.
fn append_in_slot(
    path: &std::path::Path,
    slot: &mut GapSlot,
    expected: oa_audit_core::Checkpoint,
    event: Event,
) -> Result<(oa_audit_core::Checkpoint, oa_audit_core::AuditReceipt), oa_audit_log::shell::LogError>
{
    // A deliberately caused I/O failure (a full disk, a removed directory) can only inflate these
    // counts: a gap states what was lost, and nothing a caller can do makes the log say less.
    let before = slot.gap.lost();
    let appending = std::time::Instant::now();
    // The path is held (busy) across a call that does not return, as the file's own lock is; the
    // spawn gate of the tests is not, or a test that starts a process would wait for it for ever.
    crate::step_io::stall_point(path, "audit-write");
    #[cfg(test)]
    let _no_spawn = (!is_ungated(path)).then(|| {
        crate::probe_cycle::test_support::SPAWN_GATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let result = oa_audit_log::shell::append_receipt_resuming(path, expected, event, &mut slot.gap);
    crate::wait_split::note_audit(crate::wait_split::since_ns(appending));
    note_appended(path, slot, before, 1, &result, &|| Some(event));
    result
}

/// What an append of `rows` rows came to, in the slot of its path: the losses the gap now counts
/// past `before`, and the identity of the file. `last` gives the last of the rows.
fn note_appended<T>(
    path: &std::path::Path,
    slot: &mut GapSlot,
    before: u64,
    rows: u64,
    result: &Result<T, oa_audit_log::shell::LogError>,
    last: &dyn Fn() -> Option<Event>,
) {
    // Cumulative, so the monitor sees each new loss however many gaps were closed before.
    let lost = slot.gap.lost().saturating_sub(before);
    slot.lost_total = slot.lost_total.saturating_add(lost);
    if lost > 0 {
        slot.last_event = last();
    }
    // The log is not the length this session left it at: an entry refused as a break, not a gap.
    // It is counted for the fill row and the manifest, and the append error is the technician's
    // alarm.
    if matches!(
        result,
        Err(oa_audit_log::shell::LogError::LengthChanged { .. })
    ) {
        slot.lost_total = slot.lost_total.saturating_add(rows);
    }
    // The file is the chain's only once an append took: a failed first append can leave an empty
    // file that the next genesis append is still the start of.
    if result.is_ok() {
        if let Some(identity) = file_identity(path) {
            slot.file_id = Some(identity);
        }
    }
}

/// The paths whose chain a call is writing now, and since when that call has run (a batch of rows
/// makes several, each timed from its own start: [`note_call`]). The global table of gaps is never
/// held across a file call: a writer takes a copy of its path's slot and puts it back when the call
/// returns, so a call that hangs holds that path only, and no step that reads the table waits
/// behind it. A second writer on a path that is busy waits [`BUSY_WAIT`] for it, as two threads
/// appending to a healthy chain wait for each other, and is refused after that, as one that meets
/// the file's lock is.
static BUSY: std::sync::Mutex<Vec<(std::path::PathBuf, std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());

/// Woken when a path leaves [`BUSY`].
static BUSY_FREE: std::sync::Condvar = std::sync::Condvar::new();

/// How long a write waits for another write to the same chain: a healthy append, with its sync,
/// takes a few milliseconds and a loaded machine some tens; half a second is far past both and
/// short of anything a person waits for. A call that is still running after it is hung.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// What an append is refused with when another call is writing the same chain.
const CHAIN_BUSY: &str = "audit log is busy; REPORT TO TECHNICIAN";

/// Why a path's slot was not given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotRefused {
    /// Another call has held the path for [`BUSY_WAIT`].
    Busy,
    /// The gap bookkeeping has no room for another path.
    Full,
}

impl SlotRefused {
    fn text(self) -> &'static str {
        match self {
            Self::Busy => CHAIN_BUSY,
            Self::Full => GAP_TABLE_FULL,
        }
    }
}

/// The holder of the path `key` begins another call on the disk.
fn note_call(key: &std::path::Path) {
    let mut busy = BUSY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, since)) = busy.iter_mut().find(|(held, _)| held.as_path() == key) {
        *since = std::time::Instant::now();
    }
}

/// How long the call on the disk that holds the chain at `path` has run, when one does: a call past
/// the time a disk may take is one it has not answered.
pub(crate) fn busy_for(path: &std::path::Path) -> Option<std::time::Duration> {
    let key = cached_key(path)?;
    BUSY.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(held, _)| *held == key)
        .map(|(_, since)| since.elapsed())
}

/// Takes the slot of `key` for a write: a copy, with the path marked busy.
fn take_slot(
    key: &std::path::Path,
    identity: Option<(u64, u64)>,
    new_file: bool,
) -> Result<GapSlot, SlotRefused> {
    let by = std::time::Instant::now() + BUSY_WAIT;
    let mut busy = BUSY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(test)]
    let mut waiting = false;
    while busy.iter().any(|(path, _)| path == key) {
        let left = by.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            #[cfg(test)]
            note_waiter(key, false, waiting);
            return Err(SlotRefused::Busy);
        }
        #[cfg(test)]
        {
            note_waiter(key, true, waiting);
            waiting = true;
        }
        busy = BUSY_FREE
            .wait_timeout(busy, left)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
    #[cfg(test)]
    note_waiter(key, false, waiting);
    let mut gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = gap_slot(
        &mut gaps,
        key.to_path_buf(),
        identity,
        new_file,
        MAX_GAP_PATHS,
    )
    .map(|slot| *slot)
    .ok_or(SlotRefused::Full)?;
    busy.push((key.to_path_buf(), std::time::Instant::now()));
    Ok(slot)
}

/// Puts the slot back after the write and frees the path.
fn put_slot(key: std::path::PathBuf, slot: GapSlot) {
    // Tests check here, whoever frees a path, that nothing is on the chain without its result.
    #[cfg(test)]
    row_hook(&key, "releasing");
    {
        let mut gaps = GAPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gaps.insert(key.clone(), slot);
    }
    BUSY.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(path, _)| *path != key);
    BUSY_FREE.notify_all();
}

/// Tests: chains whose appends do not hold the read side of the spawn gate, because a test hangs a
/// call inside them for good and a call that held the gate would keep every test that starts a
/// process waiting with it.
#[cfg(test)]
static UNGATED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Tests: appends to the chain at `path` do not hold the spawn gate.
#[cfg(test)]
pub(crate) fn ungate(path: &std::path::Path) {
    if let Some(key) = cached_key(path) {
        UNGATED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(key);
    }
}

#[cfg(test)]
fn is_ungated(path: &std::path::Path) -> bool {
    cached_key(path).is_some_and(|key| {
        UNGATED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key)
    })
}

/// Tests: the writers waiting for each path, so that a test can let a holder go on only when
/// another writer is known to be waiting behind it.
#[cfg(test)]
static WAITERS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn note_waiter(key: &std::path::Path, waits: bool, was_waiting: bool) {
    let mut waiters = WAITERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if waits && !was_waiting {
        waiters.push(key.to_path_buf());
    } else if !waits && was_waiting {
        if let Some(at) = waiters.iter().position(|path| path == key) {
            waiters.remove(at);
        }
    }
}

/// Tests: how many writers wait for the chain at `path` now.
#[cfg(test)]
pub(crate) fn waiters_for(path: &std::path::Path) -> usize {
    let Some(key) = cached_key(path) else {
        return 0;
    };
    WAITERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|waiting| **waiting == key)
        .count()
}

/// Tests: a hook at the points of a row's turn ("before-claim", "held" and "published"), by path,
/// for a test that lets two writers meet at an exact place without sleeping.
#[cfg(test)]
pub(crate) type RowHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
static ROW_HOOKS: std::sync::Mutex<Vec<(std::path::PathBuf, RowHook)>> =
    std::sync::Mutex::new(Vec::new());

/// Tests: sets the hook of the chain at `path` (`None` removes it).
#[cfg(test)]
pub(crate) fn set_row_hook(path: &std::path::Path, hook: Option<RowHook>) {
    let Some(key) = cached_key(path) else {
        return;
    };
    let mut hooks = ROW_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    hooks.retain(|(known, _)| *known != key);
    if let Some(hook) = hook {
        hooks.push((key, hook));
    }
}

#[cfg(test)]
fn row_hook(path: &std::path::Path, point: &str) {
    let Some(key) = cached_key(path) else {
        return;
    };
    let hook = ROW_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, hook)| std::sync::Arc::clone(hook));
    if let Some(hook) = hook {
        hook(point);
    }
}

/// What the chain at one path has lost: the open gap, and every entry lost since the session began.
#[derive(Clone, Copy, Debug, Default)]
struct GapSlot {
    gap: oa_audit_log::shell::Gap,
    lost_total: u64,
    /// The last entry lost, whose principal, role and time a closing marker carries.
    last_event: Option<Event>,
    /// The file these figures are for. A different file under the same path in mid-session is not
    /// taken as a new chain: the figures stay and the change is counted as a loss.
    file_id: Option<(u64, u64)>,
}

/// The gaps of the audit files this process writes, by canonical path. A gap belongs to the file,
/// not to a runtime that holds its position, so a copy of the runtime sees the same one.
static GAPS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, GapSlot>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Paths kept. Past this, only slots that never appended and never lost anything make room; one
/// that holds losses, an open gap or the length of its chain is never dropped, and when every
/// slot has one the new path's append is refused with [`GAP_TABLE_FULL`] and counted in
/// [`uncounted_losses`].
// The unit tests of the crate run hundreds of sessions in one process, each on a path of its own
// that stays held; a real session writes one audit file, so the bound is tested through `gap_slot`.
const MAX_GAP_PATHS: usize = if cfg!(test) { 1 << 16 } else { 64 };

/// What an append is refused with when the gap bookkeeping has no room for another path.
const GAP_TABLE_FULL: &str = "audit chain bookkeeping is full; REPORT TO TECHNICIAN";

/// What an append is refused with when its path has a `..` in the part that does not exist yet,
/// which has no one canonical form.
const KEY_REFUSED: &str =
    "audit chain path is relative or holds .. where nothing exists yet; REPORT TO TECHNICIAN";

/// What a session is refused with when its audit file path is relative.
pub(crate) const AUDIT_PATH_RELATIVE: &str =
    "audit file path is not absolute; REPORT TO TECHNICIAN";

/// What a session is refused with when the audit file it would continue is in the old (V1) format,
/// which is read and verified but never appended to.
pub(crate) const AUDIT_CHAIN_LEGACY: &str =
    "audit file is in the old format and cannot be continued; start a new chain file";

/// What a session is refused with when the audit file it would start on cannot be read or does not
/// begin as a chain.
pub(crate) const AUDIT_CHAIN_UNREADABLE: &str =
    "audit file cannot be read as a chain; REPORT TO TECHNICIAN";

/// Entries refused with no slot to count them in ([`GAP_TABLE_FULL`], [`KEY_REFUSED`]), for the
/// whole process. They are on the fill line and in the manifest.
static UNCOUNTED_LOSSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The entries lost that no gap could be kept for.
pub(crate) fn uncounted_losses() -> u64 {
    UNCOUNTED_LOSSES.load(std::sync::atomic::Ordering::Relaxed)
}

use std::io;

/// Keys by the path as given, so the canonical form is worked out once per path and a relative
/// path stays resolved against the directory it first met.
static KEYS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, std::path::PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The key of `path`, or none when it cannot have one.
fn cached_key(path: &std::path::Path) -> Option<std::path::PathBuf> {
    // A relative path would mean another file after a chdir; the session resolves it at its start
    // (`AUDIT_PATH_RELATIVE`), so the cache cannot be made stale. One session per process is
    // assumed: the bookkeeping is by path, for the whole process.
    if !path.is_absolute() {
        return None;
    }
    let mut keys = KEYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = keys.get(path) {
        return Some(key.clone());
    }
    let key = canonical_key(path)?;
    if keys.len() < MAX_GAP_PATHS * 4 {
        keys.insert(path.to_path_buf(), key.clone());
    }
    Some(key)
}

/// The path with its deepest existing ancestor made canonical and the rest kept as written, so the
/// key is the same before the file and its directory exist and after, and for every alias of it.
/// None when a `..` stands in the part that does not exist yet.
fn canonical_key(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut rest = Vec::new();
    let mut base = absolute.as_path();
    loop {
        if let Ok(canonical) = base.canonicalize() {
            let mut key = canonical;
            key.extend(rest.iter().rev());
            return Some(key);
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                base = parent;
            }
            _ if base
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir)) =>
            {
                return None
            }
            _ => return Some(absolute),
        }
    }
}

#[cfg(unix)]
fn file_identity(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    // seal-allow: lstat of the session's own audit chain, for its file identity; opens and reads nothing
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_identity(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// Whether nothing is in the file yet: it is missing or empty, so a genesis append starts a chain.
fn file_is_new(path: &std::path::Path) -> bool {
    // seal-allow: lstat of the session's own audit chain, for its length; opens and reads nothing
    std::fs::symlink_metadata(path).map_or(true, |meta| meta.len() == 0)
}

/// The slot of `key`. A genesis append over a missing or empty file (`new_file`) forgets the file
/// the slot had seen, so the identity of a reused inode is never compared. Open gaps and losses are
/// never reset: they stay with the path for the whole session, and a different file under the path
/// in mid-session keeps them and counts one more loss, so the table raises full. None when the
/// table is full of open gaps.
fn gap_slot(
    gaps: &mut std::collections::BTreeMap<std::path::PathBuf, GapSlot>,
    key: std::path::PathBuf,
    identity: Option<(u64, u64)>,
    new_file: bool,
    max: usize,
) -> Option<&mut GapSlot> {
    if let Some(slot) = gaps.get_mut(&key) {
        if new_file {
            slot.file_id = None;
        } else if let (Some(old), Some(now)) = (slot.file_id, identity) {
            if old != now {
                slot.lost_total = slot.lost_total.saturating_add(1);
                slot.file_id = Some(now);
            }
        }
    } else if gaps.len() >= max {
        // A slot that holds losses, an open gap or the length of its chain is never dropped: the
        // path would be unwatched. Only a slot with none of them (nothing ever appended or lost)
        // makes room, and with none left the new path is refused.
        gaps.retain(|_, slot| {
            slot.lost_total > 0 || slot.gap.alarm() || slot.gap.length().is_some()
        });
        if gaps.len() >= max {
            return None;
        }
    }
    Some(gaps.entry(key).or_default())
}

/// The open gap of the chain at `path` and the entries it has lost since the session began. A gap
/// is open from the first entry the log could not record until it takes one again; the figures are
/// for the technician's alarm and the fill monitor.
pub(crate) fn chain_gap(path: &std::path::Path) -> (oa_audit_log::shell::Gap, u64) {
    let Some(key) = cached_key(path) else {
        return (oa_audit_log::shell::Gap::default(), 0);
    };
    let gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    gaps.get(&key)
        .map_or((oa_audit_log::shell::Gap::default(), 0), |slot| {
            (slot.gap, slot.lost_total)
        })
}

/// What ending the chain left: the gap still open, the entries lost, and where the chain stands.
pub(crate) struct ChainClose {
    pub gap: oa_audit_log::shell::Gap,
    pub lost_total: u64,
    pub checkpoint: oa_audit_core::Checkpoint,
}

/// Ends the chain at `path`, which stands at `expected`: with a gap open, tries one last marker
/// (no entry follows it). The marker moves the chain's end, so the checkpoint it leaves is
/// returned for the session to carry.
pub(crate) fn close_chain(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
) -> ChainClose {
    let mut close = ChainClose {
        gap: oa_audit_log::shell::Gap::default(),
        lost_total: 0,
        checkpoint: expected,
    };
    let Some(key) = cached_key(path) else {
        return close;
    };
    let Ok(mut mine) = take_slot(&key, None, false) else {
        return close;
    };
    let slot = &mut mine;
    if let Some(event) = slot.last_event.filter(|_| slot.gap.alarm()) {
        if let Ok(end) =
            oa_audit_log::shell::append_gap_marker(path, expected, &event, &mut slot.gap)
        {
            close.checkpoint = end;
        }
    }
    close.gap = slot.gap;
    close.lost_total = slot.lost_total;
    put_slot(key, mine);
    close
}

/// How an entry ended.
// A7.2: cold enum, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryResult<'a> {
    Accepted,
    Refused(&'a str),
    Expired,
    /// A point-out ended because its flight changed: the reason, in fixed upper-case words.
    Ended(&'a str),
    Undone,
    /// The entry met a console limit and was never read. It names no flight and no intent (the
    /// record's intent and identity are unused). `unit` is the position the console was set to
    /// and `controller` the one signed on at it, `None` when nobody is; `row` is the console
    /// row's text.
    LimitRefused {
        unit: u32,
        controller: Option<[u8; 8]>,
        row: &'a str,
    },
}

/// One entry to record. `prior` is `None` when the entry was refused before the flight view was read.
// A7.2: cold struct, size guard waived; one per entry.
/// The wall and monotonic clock readings an entry's audit record carries. Read once by the
/// outer edge (the live session, the console or the CLI) and logged with the cutoff that holds
/// the entry; dispatch and replay take them as given and read no clock.
// A7.2: cold struct, size guard waived; one per cutoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub wall_ms: i64,
    pub monotonic_ns: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct EntryRecord<'a> {
    pub actor_unit: u32,
    pub identity: FlightIdentity,
    pub intent: Intent,
    /// The position, sector and controller, in a session with a sector config.
    pub acted: Option<Acted>,
    pub prior: Option<Prior>,
    pub new_value: Option<Prior>,
    pub result: EntryResult<'a>,
    /// Recorded (replay) time of the entry, nanoseconds; the audit record's own time.
    pub time_ns: u64,
    pub wall_ms: i64,
    pub monotonic_ns: u64,
}

pub(crate) fn clean(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn value_text(value: Option<Prior>) -> String {
    match value {
        None => "NOT READ".into(),
        Some(Prior::None) => "NONE".into(),
        Some(Prior::Altitude(feet)) => format!("{feet} FT"),
        Some(Prior::Unit(unit)) => format!("UNIT {unit}"),
        Some(Prior::Other) => "OTHER FORM".into(),
    }
}

fn result_text(result: EntryResult<'_>) -> String {
    match result {
        EntryResult::Accepted => "ACCEPTED".into(),
        EntryResult::Refused(reason) => format!("REFUSED: {}", clean(reason, 120)),
        EntryResult::Expired => "EXPIRED".into(),
        EntryResult::Ended(reason) => format!("ENDED: {}", clean(reason, 120)),
        EntryResult::Undone => "UNDONE".into(),
        EntryResult::LimitRefused {
            unit,
            controller,
            row,
        } => {
            let controller = controller.map_or_else(
                || "none".to_owned(),
                |name| clean(&String::from_utf8_lossy(&name), 8),
            );
            format!(
                "LIMIT REFUSED unit={unit} controller={controller}: {}",
                clean(row, 120)
            )
        }
    }
}

/// The intent an entry asked for; a limit-refused entry was never read, so it asked for none.
fn intent_text(record: &EntryRecord<'_>) -> String {
    match record.result {
        EntryResult::LimitRefused { .. } => "none".into(),
        _ => format!("{:?}", record.intent),
    }
}

fn event_for(record: &EntryRecord<'_>) -> Result<Event, String> {
    let identity = record.identity;
    let mut details = String::from("CONTROLLER-ENTRY-V1\n");
    let _ = write!(
        details,
        "unit\t{}\nauth\t{}\nflight_gufi\t{}\naddress\t{:06X}\ncentre\t{}\nplan\t{}\nintent\t{}\nprior\t{}\nnew\t{}\nresult\t{}\nwall_ms\t{}\nmonotonic_ns\t{}\n",
        record.actor_unit,
        ENTRY_MESSAGES.principal_unauthenticated,
        hex(&identity.gufi),
        identity.aircraft_address,
        clean(&String::from_utf8_lossy(&identity.centre), 4),
        hex(&identity.plan_id),
        intent_text(record),
        value_text(record.prior),
        value_text(record.new_value),
        result_text(record.result),
        record.wall_ms,
        record.monotonic_ns,
    );
    if let Some(acted) = record.acted {
        let text = |name: [u8; 8]| clean(crate::sectors::name_text(&name).as_str(), 8);
        let controller = acted.controller.map_or_else(|| "none".to_owned(), text);
        let _ = write!(
            details,
            "position\t{}\nsector\t{}\ncontroller\t{controller}\n",
            text(acted.position),
            text(acted.sector),
        );
    }
    let target_text = format!(
        "ENTRY unit={} addr={:06X}",
        record.actor_unit, identity.aircraft_address
    );
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("entry audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("entry audit details: {error:?}"))?;
    let event = Event {
        principal: u64::from(record.actor_unit),
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns: record.time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("entry audit event: {error:?}"))?;
    Ok(event)
}

/// The event of `record` for the outbox, once its principal is authorized: what the chain will
/// hold, or why it will not hold it.
pub(crate) fn queued_event(
    audit: &AlertControlAudit,
    record: &EntryRecord<'_>,
) -> Result<Event, String> {
    oa_audit_core::authorize_principal(
        &audit.registry,
        u64::from(record.actor_unit),
        Action::ControllerEntry,
    )
    .map_err(|error| format!("entry principal refused: {error:?}"))?;
    event_for(record)
}

/// Append one entry to the chain and return its sequence number. The caller applies the entry
/// only when this returns `Ok`; on `Err` the chain position is unchanged.
pub fn append_entry(
    audit: &mut AlertControlAudit,
    record: &EntryRecord<'_>,
) -> Result<u64, String> {
    let event = event_of(&audit.registry, record)?;
    let (checkpoint, receipt) = append_receipt(&audit.audit_log, audit.checkpoint, event)
        .map_err(|error| format!("entry audit append: {error:?}"))?;
    audit.checkpoint = checkpoint;
    Ok(receipt.sequence())
}

/// The audit event of `record`, made by a principal the registry names; no chain is touched.
pub(crate) fn event_of(
    registry: &oa_audit_core::PrincipalRegistry,
    record: &EntryRecord<'_>,
) -> Result<Event, String> {
    oa_audit_core::authorize_principal(
        registry,
        u64::from(record.actor_unit),
        Action::ControllerEntry,
    )
    .map_err(|error| format!("entry principal refused: {error:?}"))?;
    event_for(record)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-UI-026
    #[test]
    fn clean_keeps_printable_ascii_and_masks_everything_else() {
        assert_eq!(clean("AAL 123~!", 20), "AAL 123~!");
        assert_eq!(clean("A\tB\nC\u{1}D\u{7f}E\u{e9}F", 20), "A?B?C?D?E?F");
        assert_eq!(clean(" ", 4), " ");
        assert_eq!(clean("ABCDEF", 4), "ABCD");
        assert_eq!(clean("ABCDEF", 0), "");
    }

    // REQ: OA-UI-026
    #[test]
    fn hex_writes_two_lowercase_digits_per_byte() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0xab, 0x0f, 0xff]), "00ab0fff");
    }

    // Derivation: a child process made while a log is open holds a copy of the log's descriptor,
    // and so its lock, until it execs. Every append takes the read side of the spawn gate and a
    // test spawn takes the write side, so while a spawn holds the gate an append waits, and it
    // goes through once the gate is let go.
    // REQ: OA-AUDIT-006
    #[test]
    fn an_append_waits_while_a_test_spawn_holds_the_gate() {
        let dir = std::env::temp_dir().join(format!("oa-entry-spawn-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        let (target, target_len) = oa_audit_core::target(b"ENTRY gate").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gate").unwrap();
        let event = Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns: 1,
            details,
            details_len,
        };
        let gate = crate::probe_cycle::test_support::SPAWN_GATE
            .write()
            .unwrap();
        let (sent, appended) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let done = append_receipt(&path, oa_audit_core::genesis(), event).is_ok();
                sent.send(done).unwrap();
            });
            assert_eq!(
                appended.recv_timeout(std::time::Duration::from_millis(300)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                "the append went through while a spawn held the gate"
            );
            drop(gate);
            assert_eq!(appended.recv(), Ok(true));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A chain that cannot be written is in alarm with the entries it lost counted, and when it can
    // be written again a gap record with the count and times goes ahead of the next entry, which
    // the chain verifies whole with. The count of entries lost since the session began stays.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_chain_that_could_not_be_written_records_its_gap_when_it_can_be() {
        let dir = std::env::temp_dir().join(format!("oa-entry-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("entry-audit.log");
        let (target, target_len) = oa_audit_core::target(b"ENTRY gap").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gap").unwrap();
        let event = |time_ns| Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        };
        assert_eq!(chain_gap(&path).1, 0);
        for time in [10, 20, 30] {
            assert!(append_receipt(&path, oa_audit_core::genesis(), event(time)).is_err());
        }
        let (open, total) = chain_gap(&path);
        assert_eq!(
            (open.lost(), open.first_ns(), open.last_ns(), total),
            (3, 10, 30, 3)
        );
        std::fs::create_dir_all(&dir).unwrap();
        let (checkpoint, _) = append_receipt(&path, oa_audit_core::genesis(), event(40)).unwrap();
        assert_eq!(checkpoint.count, 2);
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 3));
        let mut actions = Vec::new();
        oa_audit_log::shell::read_records(&path, checkpoint, &mut |record| {
            actions.push((record.event.action, record.event.time_ns));
        })
        .unwrap();
        assert_eq!(
            actions,
            [(Action::ChainGap, 40), (Action::ControllerEntry, 40)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn event(time_ns: u64) -> Event {
        let (target, target_len) = oa_audit_core::target(b"ENTRY gap").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gap").unwrap();
        Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        }
    }

    fn fresh_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-entry-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // A session that ends with a gap open writes a last marker when the log takes it, and when it
    // does not the gap and the count stay in what close_chain returns for the manifest.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_session_that_ends_with_a_gap_open_closes_it_or_reports_it() {
        let dir = fresh_dir("close-gap");
        let path = dir.join("entry-audit.log");
        for time in [10, 20] {
            assert!(append_receipt(&path, oa_audit_core::genesis(), event(time)).is_err());
        }
        // The log still cannot be written: the gap stays open and is reported.
        let close = close_chain(&path, oa_audit_core::genesis());
        let (open, total) = (close.gap, close.lost_total);
        assert_eq!(
            (open.lost(), open.first_ns(), open.last_ns(), total),
            (2, 10, 20, 2)
        );
        assert_eq!(close.checkpoint, oa_audit_core::genesis());
        std::fs::create_dir_all(&dir).unwrap();
        let close = close_chain(&path, oa_audit_core::genesis());
        let (open, total) = (close.gap, close.lost_total);
        assert_eq!((open.alarm(), total), (false, 2));
        assert_eq!(
            close.checkpoint.count, 1,
            "the marker moved the end of the chain"
        );
        let mut actions = Vec::new();
        let end = oa_audit_core::Checkpoint {
            count: 1,
            ..oa_audit_core::genesis()
        };
        // The marker alone is on the chain; its tail is the one the verifier reports.
        let _ = oa_audit_log::shell::read_records(&path, end, &mut |record| {
            actions.push(record.event.action);
        });
        assert_eq!(actions, [Action::ChainGap]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The same file under two spellings of its path is one slot.
    // REQ: OA-AUDIT-006
    #[test]
    fn the_gap_of_a_path_is_the_same_under_every_spelling_of_it() {
        let dir = fresh_dir("alias");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let path = dir.join("a").join("entry-audit.log");
        let alias = dir.join("a").join("..").join("a").join("entry-audit.log");
        assert_eq!(canonical_key(&path), canonical_key(&alias));
        // A directory made after the first failure does not change the key either.
        let later = dir.join("b").join("entry-audit.log");
        let before = canonical_key(&later);
        std::fs::create_dir_all(dir.join("b")).unwrap();
        assert_eq!(before, canonical_key(&later));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // At the bound, slots with nothing lost go first, then closed gaps; an open gap is never
    // dropped, and when all are open the next path is refused, not left unwatched.
    // REQ: OA-AUDIT-006
    #[test]
    fn the_gap_table_drops_closed_slots_first_and_refuses_rather_than_drop_an_open_gap() {
        let mut gaps = std::collections::BTreeMap::new();
        // An open gap can only come from a failed append, as in a session.
        let open = |lost: u64| {
            let mut gap = oa_audit_log::shell::Gap::default();
            let nowhere = std::path::Path::new("/nonexistent-oa-gap-dir/chain.log");
            for time in 1..=lost {
                let _ = oa_audit_log::shell::append_receipt_resuming(
                    nowhere,
                    oa_audit_core::genesis(),
                    event(time),
                    &mut gap,
                );
            }
            GapSlot {
                gap,
                lost_total: lost,
                ..GapSlot::default()
            }
        };
        let closed = GapSlot {
            lost_total: 4,
            ..GapSlot::default()
        };
        gaps.insert(std::path::PathBuf::from("/a"), open(1));
        gaps.insert(std::path::PathBuf::from("/b"), closed);
        gaps.insert(std::path::PathBuf::from("/c"), GapSlot::default());
        assert!(gap_slot(&mut gaps, "/d".into(), None, false, 3).is_some());
        assert!(gaps.contains_key(std::path::Path::new("/a")));
        assert!(
            gaps.contains_key(std::path::Path::new("/b")),
            "closed kept: room was made"
        );
        assert!(!gaps.contains_key(std::path::Path::new("/c")));
        // Now fill it with open gaps only.
        let mut full = std::collections::BTreeMap::new();
        for name in ["/a", "/b", "/c"] {
            full.insert(std::path::PathBuf::from(name), open(1));
        }
        assert!(gap_slot(&mut full, "/d".into(), None, false, 3).is_none());
        assert_eq!(full.len(), 3, "no open gap was dropped");
        // A path already held is always found.
        assert!(gap_slot(&mut full, "/a".into(), None, false, 3).is_some());
    }

    // A different file under the path in mid-session is not a new chain: the open gap and the count
    // stay, and the change is counted as one more loss so the table raises full.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_file_replaced_mid_session_keeps_the_gap_and_counts_a_loss() {
        let mut gaps = std::collections::BTreeMap::new();
        let key = std::path::PathBuf::from("/chain");
        let mut slot = GapSlot::default();
        let nowhere = std::path::Path::new("/nonexistent-oa-gap-dir/chain.log");
        for time in [1, 2] {
            let _ = oa_audit_log::shell::append_receipt_resuming(
                nowhere,
                oa_audit_core::genesis(),
                event(time),
                &mut slot.gap,
            );
        }
        slot.lost_total = 2;
        slot.file_id = Some((1, 100));
        gaps.insert(key.clone(), slot);
        let kept = gap_slot(&mut gaps, key.clone(), Some((1, 200)), false, 4).unwrap();
        assert_eq!((kept.gap.lost(), kept.lost_total), (2, 3));
        assert_eq!(kept.file_id, Some((1, 200)));
        // The same file again counts nothing more.
        let again = gap_slot(&mut gaps, key, Some((1, 200)), false, 4).unwrap();
        assert_eq!(again.lost_total, 3);
    }

    // At genesis over an empty or missing file the slot forgets the file it saw, whatever the new
    // file's identity, but keeps what was lost.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_genesis_over_a_new_file_forgets_the_file_but_keeps_the_losses() {
        let mut gaps = std::collections::BTreeMap::new();
        let key = std::path::PathBuf::from("/chain");
        let slot = GapSlot {
            lost_total: 5,
            file_id: Some((1, 100)),
            ..GapSlot::default()
        };
        gaps.insert(key.clone(), slot);
        let kept = gap_slot(&mut gaps, key, Some((1, 100)), true, 4).unwrap();
        assert_eq!((kept.lost_total, kept.file_id), (5, None));
    }

    // A first append that fails after the file exists (here it is not writable) is not the file's
    // chain: the next genesis append succeeds with a marker, and the one loss is still counted.
    // REQ: OA-AUDIT-006
    #[cfg(unix)]
    #[test]
    fn a_failed_first_append_keeps_its_loss_when_the_next_genesis_append_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("first-fails");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(append_receipt(&path, oa_audit_core::genesis(), event(5)).is_err());
        assert_eq!(chain_gap(&path).1, 1);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (end, _) = append_receipt(&path, oa_audit_core::genesis(), event(6)).unwrap();
        assert_eq!(end.count, 2, "the gap marker, then the entry");
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 1));
        let mut actions = Vec::new();
        oa_audit_log::shell::read_records(&path, end, &mut |record| {
            actions.push(record.event.action);
        })
        .unwrap();
        assert_eq!(actions, [Action::ChainGap, Action::ControllerEntry]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A `..` in the part of a path that does not exist yet has no one canonical form: refused, and
    // the entry is counted where no slot could hold it.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_dotdot_in_a_part_that_does_not_exist_is_refused_and_counted() {
        let dir = fresh_dir("dotdot");
        let bad = dir.join("missing").join("..").join("entry-audit.log");
        assert_eq!(canonical_key(&bad), None);
        let before = uncounted_losses();
        let refused = append_receipt(&bad, oa_audit_core::genesis(), event(1));
        assert!(refused.is_err());
        assert!(uncounted_losses() > before);
        assert_eq!(chain_gap(&bad).1, 0);
    }

    // Records removed from the middle of the chain, the last two left intact: the next append is
    // refused as a break (the tail check alone would take it), counted for the fill row, and the
    // file is left as it is.
    // REQ: OA-AUDIT-006
    #[test]
    fn records_removed_from_the_middle_of_the_session_chain_are_a_break_not_a_gap() {
        let dir = fresh_dir("middle-removed");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        let mut state = oa_audit_core::genesis();
        for time in 1..=10 {
            state = append_receipt(&path, state, event(time)).unwrap().0;
        }
        // Records are laid end to end, each closing with its own length.
        let data = std::fs::read(&path).unwrap();
        let mut ends = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let target = usize::from(data[at + 45]);
            let details_at = at + 46 + target;
            let details = usize::from(u16::from_le_bytes([data[details_at], data[details_at + 1]]));
            at = details_at + 2 + details + 68;
            ends.push(at);
        }
        assert_eq!(ends.len(), 10);
        let mut cut = data[..ends[1]].to_vec();
        cut.extend_from_slice(&data[ends[4]..]);
        std::fs::write(&path, &cut).unwrap();
        let result = append_receipt(&path, state, event(11));
        assert!(
            matches!(
                result,
                Err(oa_audit_log::shell::LogError::LengthChanged { .. })
            ),
            "{:?}",
            result.map(|_| ())
        );
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 1), "counted, and not a gap");
        assert_eq!(std::fs::read(&path).unwrap(), cut);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A slot that has appended holds the length of its chain and is never dropped to make room,
    // though nothing was lost: the new path is refused instead.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_slot_holding_a_chain_length_is_never_evicted() {
        let dir = fresh_dir("held-length");
        std::fs::create_dir_all(&dir).unwrap();
        let mut gaps = std::collections::BTreeMap::new();
        for name in ["a", "b"] {
            let mut gap = oa_audit_log::shell::Gap::default();
            oa_audit_log::shell::append_receipt_resuming(
                &dir.join(name),
                oa_audit_core::genesis(),
                event(1),
                &mut gap,
            )
            .unwrap();
            assert!(gap.length().is_some());
            gaps.insert(
                std::path::PathBuf::from(name),
                GapSlot {
                    gap,
                    ..GapSlot::default()
                },
            );
        }
        assert!(gap_slot(&mut gaps, "c".into(), None, false, 2).is_none());
        assert_eq!(gaps.len(), 2, "neither was dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Derivation: a second write to a chain waits for the first, and a first that returns in
    // 100 ms is far inside BUSY_WAIT, so the second is not refused and sees the slot the first put
    // back; a first that does not return for longer than BUSY_WAIT is a hung call, and the second
    // is refused as busy at BUSY_WAIT, not before and not long after.
    // REQ: OA-REG-116
    #[test]
    fn a_second_write_to_a_chain_waits_for_the_first_and_is_refused_only_past_the_wait() {
        let dir = std::env::temp_dir().join(format!("oa-entry-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let key = cached_key(&dir.join("entry-audit.log")).unwrap();
        for (hold_ms, refused) in [(100u64, false), (BUSY_WAIT.as_millis() as u64 + 400, true)] {
            let first = take_slot(&key, None, false).unwrap();
            let (key2, began) = (key.clone(), std::time::Instant::now());
            let second = std::thread::spawn(move || {
                let got = take_slot(&key2, None, false);
                let waited = began.elapsed();
                if let Ok(slot) = got {
                    put_slot(key2, slot);
                }
                (got.is_err(), waited)
            });
            std::thread::sleep(std::time::Duration::from_millis(hold_ms));
            put_slot(key.clone(), first);
            let (was_refused, waited) = second.join().unwrap();
            assert_eq!(was_refused, refused, "held {hold_ms} ms");
            if refused {
                assert!(waited >= BUSY_WAIT && waited < BUSY_WAIT * 3, "{waited:?}");
            } else {
                assert!(waited >= std::time::Duration::from_millis(90), "{waited:?}");
            }
        }
        // Two threads appending to one healthy chain, one record each time and the checkpoint
        // carried between them: none is refused as busy.
        let path = dir.join("entry-audit.log");
        let at = std::sync::Mutex::new(oa_audit_core::genesis());
        let refused_busy = std::sync::atomic::AtomicU64::new(0);
        let other = std::sync::Mutex::new(Vec::<String>::new());
        std::thread::scope(|scope| {
            for n in 0..2u64 {
                let (at, refused_busy, other, path) = (&at, &refused_busy, &other, &path);
                scope.spawn(move || {
                    for i in 0..20u64 {
                        let mut at = at.lock().unwrap();
                        let (target, target_len) = oa_audit_core::target(b"ENTRY busy").unwrap();
                        let (details, details_len) = oa_audit_core::details(b"busy").unwrap();
                        let event = Event {
                            principal: 1,
                            role: oa_audit_core::Role::Operate,
                            action: oa_audit_core::Action::ControllerEntry,
                            target,
                            target_len,
                            time_ns: n * 100 + i + 1,
                            details,
                            details_len,
                        };
                        match append_queued(path, *at, event) {
                            Ok((next, _)) => *at = next,
                            Err(error) if format!("{error:?}").contains(CHAIN_BUSY) => {
                                refused_busy.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            Err(error) => other.lock().unwrap().push(format!("{error:?}")),
                        }
                    }
                });
            }
        });
        assert_eq!(refused_busy.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(
            other.lock().unwrap().is_empty(),
            "{:?}",
            other.lock().unwrap()
        );
        assert_eq!(at.lock().unwrap().count, 40);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
