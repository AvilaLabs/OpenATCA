//! The entries that wait for their records and the records that wait for the chain (OA-REG-116).
//! Shell.
//!
//! With the entry chain deferred, the step makes no call on the chain's file. A record an entry
//! makes is queued in the outbox, in the order the step made it; the writer thread appends the
//! outbox rows in that order, and a logged input (`ChainFlush`) says when the step takes their
//! receipts: the chain position the step reports, and with it the digest in the frame evidence,
//! moves only at those inputs, so a replay that appends the same rows at the same log positions
//! reaches the same bytes. An entry is admitted when its record is queued, is recorded when the
//! row is flushed, and takes effect at its own input after that (`EntryApply`).
//!
//! Every bound here is fixed when the table is made; nothing grows while entries are made.

use crate::alert_control::AlertControlAudit;
use crate::entry_audit::Stamp;
use crate::input::{NormalizedEvent, OperatorCommand};
use oa_audit_core::{Action, Checkpoint, Event, Role};
use oa_display::interaction::{self as ui, Intent, Prior};

/// Entries that may wait at once. At most one waits per flight, and an entry waits at most
/// [`ENTRY_RECORD_LIMIT_NS`], five seconds. A facility holds fewer than 64 positions in use at
/// once and a position makes about one entry a second, so 64 entries stand at once only when
/// every position of the largest facility has one waiting and none has been answered in five
/// seconds, which is the disk being down: the sixty-fifth is refused at once.
pub const MAX_PENDING_ENTRIES: usize = 64;

/// Rows the outbox holds. Each waiting entry holds at most two (its record and its refusal or its
/// late refusal after the record), 128 in all; the other 128 are for the refusals the engine
/// records by itself and the ends of point-outs, which are at most one outstanding per open
/// point-out. A controller's entry that finds fewer than two rows free is refused at once; a
/// record the engine makes by itself that finds none is counted as lost and marked as a gap.
pub const MAX_OUTBOX: usize = 256;

/// The longest an entry waits for its record before it is refused: five seconds, about seven
/// times the worst fsync p95 measured under load (690 ms), and under the ten seconds after which
/// the console says a recording is late (`RECORDING_LATE_AFTER`).
pub const ENTRY_RECORD_LIMIT_NS: i64 = 5_000_000_000;

/// The longest details text a row holds. An entry record is about 330 bytes with an ordinary
/// result; the longest result (a console limit refusal) adds 190, so 768 holds every record with
/// room. A longer record is refused as the chain refuses an invalid event.
pub const ROW_DETAILS_MAX: usize = 768;

/// Why an entry is refused while an earlier one on its flight waits for its record: two entries
/// on one flight would each be checked against a flight the first has not yet changed.
pub const EARLIER_RECORDING: &str = "an earlier entry on this flight is still recording";

/// Why an entry is refused when the table of entries waiting for their records is full.
pub const TOO_MANY_RECORDING: &str = "too many entries are recording";

/// Why an entry is refused when the outbox has no room for its records.
pub const OUTBOX_FULL: &str = "the entry record queue is full; REPORT TO TECHNICIAN";

/// What an entry that waited for its record is refused with when the record was not written.
pub const NOT_RECORDED: &str = "the entry could not be recorded; REPORT TO TECHNICIAN";

/// The point-out an end record is for: its flight (gufi, address) and its two positions.
pub type EndKey = (u128, u32, [u8; 8], [u8; 8]);

/// Where an admitted entry stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryState {
    /// Its record is queued or being written.
    Admitted,
    /// Its record is on the chain at this sequence, and the entry has not yet taken effect.
    Recorded { sequence: u64 },
}

/// What the entry was checked against and what it will do, kept from admission to its effect.
// A7.2: cold struct, size guard waived; at most MAX_PENDING_ENTRIES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingEntry {
    pub ticket: u64,
    pub state: EntryState,
    /// The absolute number of its record in the outbox.
    pub record_abs: u64,
    pub(crate) event: NormalizedEvent,
    pub(crate) request: OperatorCommand,
    pub(crate) head: ui::QueuedIntent,
    pub(crate) stamp: Stamp,
    pub(crate) preview: String,
    pub(crate) new_value: Option<Prior>,
    pub(crate) effective: Intent,
    pub(crate) cutoff_ms: i64,
}

/// One record of the outbox, in fixed storage: every record the dispatch family makes is a
/// controller entry by an operator, so only the principal, the time and the two texts vary.
// A7.2: cold struct, size guard waived; at most MAX_OUTBOX.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    principal: u64,
    time_ns: u64,
    target_len: u8,
    target: [u8; oa_audit_core::TARGET_CAPACITY],
    details_len: u16,
    details: [u8; ROW_DETAILS_MAX],
    /// The ticket whose record this is, while the entry waits for it.
    pub(crate) ticket: Option<u64>,
    /// The two positions of the point-out whose end this record is.
    pub(crate) end: Option<EndKey>,
}

impl Queued {
    /// The row for `event`; `Err` when its text is longer than a row holds.
    pub(crate) fn from_event(
        event: &Event,
        ticket: Option<u64>,
        end: Option<EndKey>,
    ) -> Result<Self, String> {
        let details_len = usize::from(event.details_len);
        if details_len > ROW_DETAILS_MAX
            || event.role != Role::Operate
            || event.action != Action::ControllerEntry
        {
            return Err("entry record does not fit the outbox; REPORT TO TECHNICIAN".into());
        }
        let mut details = [0u8; ROW_DETAILS_MAX];
        if let (Some(to), Some(from)) = (
            details.get_mut(..details_len),
            event.details.get(..details_len),
        ) {
            to.copy_from_slice(from);
        }
        let mut target = [0u8; oa_audit_core::TARGET_CAPACITY];
        target.copy_from_slice(&event.target);
        Ok(Self {
            principal: event.principal,
            time_ns: event.time_ns,
            target_len: event.target_len,
            target,
            details_len: event.details_len,
            details,
            ticket,
            end,
        })
    }

    /// The event the chain takes. It is 20 KiB: made on the writer thread or the replay's, not
    /// held.
    pub fn event(&self) -> Box<Event> {
        let mut details = [0u8; oa_audit_core::DETAILS_CAPACITY];
        let n = usize::from(self.details_len).min(ROW_DETAILS_MAX);
        if let (Some(to), Some(from)) = (details.get_mut(..n), self.details.get(..n)) {
            to.copy_from_slice(from);
        }
        Box::new(Event {
            principal: self.principal,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target: self.target,
            target_len: self.target_len,
            time_ns: self.time_ns,
            details,
            details_len: self.details_len,
        })
    }

    pub fn time_ns(&self) -> u64 {
        self.time_ns
    }
}

/// Entries the outbox had no room for, to be marked as a gap before the row numbered `bind_abs`
/// is appended. Fixed size, so it is carried by nothing and derived by both live and replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropTally {
    pub bind_abs: u64,
    pub lost: u64,
    pub first_ns: u64,
    pub last_ns: u64,
}

/// What a point-out's end record is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndState {
    /// No record of it is queued.
    None,
    /// Queued, not yet flushed.
    Queued,
    /// On the chain: the point-out may end.
    Recorded,
}

/// What one flushed row came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flushed {
    pub ticket: Option<u64>,
    /// The chain sequence of the record, or `None` when it was not written.
    pub sequence: Option<u64>,
}

/// The entries admitted and not yet applied, the outbox, and the ticket counter.
// A7.2: cold struct, size guard waived; one per runtime.
#[derive(Debug, PartialEq, Eq)]
pub struct PendingEntries {
    pub(crate) rows: Vec<PendingEntry>,
    next_ticket: u64,
    outbox: Vec<Queued>,
    /// Rows flushed so far: the absolute number of `outbox[0]`.
    flushed: u64,
    ends_recorded: Vec<EndKey>,
    tally: Option<DropTally>,
    /// The receipts of the writer for the rows the next flush takes, set by the live session
    /// before the input is applied; none in a replay, which appends the rows itself.
    receipts: Option<Vec<Option<Checkpoint>>>,
}

impl Clone for PendingEntries {
    /// A copy keeps every bound allocated, as the original has them: a checkpoint of the runtime
    /// must not leave a table that grows on the step.
    fn clone(&self) -> Self {
        let mut rows = Vec::with_capacity(MAX_PENDING_ENTRIES);
        rows.extend(self.rows.iter().cloned());
        let mut outbox = Vec::with_capacity(MAX_OUTBOX);
        outbox.extend(self.outbox.iter().cloned());
        let mut ends_recorded = Vec::with_capacity(MAX_OUTBOX);
        ends_recorded.extend(self.ends_recorded.iter().copied());
        Self {
            rows,
            next_ticket: self.next_ticket,
            outbox,
            flushed: self.flushed,
            ends_recorded,
            tally: self.tally,
            receipts: self.receipts.clone(),
        }
    }
}

impl Default for PendingEntries {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingEntries {
    /// A table whose every bound is allocated now.
    pub fn new() -> Self {
        Self {
            rows: Vec::with_capacity(MAX_PENDING_ENTRIES),
            next_ticket: 1,
            outbox: Vec::with_capacity(MAX_OUTBOX),
            flushed: 0,
            ends_recorded: Vec::with_capacity(MAX_OUTBOX),
            tally: None,
            receipts: None,
        }
    }

    /// Feeds `put` the table's state: what later inputs will do with it. The entries as their
    /// `Debug` text, the outbox rows as fixed fields, the counters, the ends recorded and the
    /// loss tally. The writer's receipts are not state: they are what the live session has been
    /// told and a replay has not, and the flush that takes them is what moves the state.
    pub(crate) fn write_state(&self, put: &mut dyn FnMut(&[u8])) {
        struct Text<'a>(&'a mut dyn FnMut(&[u8]));
        impl std::fmt::Write for Text<'_> {
            fn write_str(&mut self, text: &str) -> std::fmt::Result {
                (self.0)(text.as_bytes());
                Ok(())
            }
        }
        let len = |n: usize| u64::try_from(n).unwrap_or(u64::MAX).to_le_bytes();
        put(b"openatca.pending-entries\0\x01");
        put(&self.next_ticket.to_le_bytes());
        put(&self.flushed.to_le_bytes());
        put(&len(self.rows.len()));
        for entry in &self.rows {
            // The sink never fails.
            let _ = std::fmt::Write::write_fmt(&mut Text(put), format_args!("{entry:?}"));
            put(&[0xFF]);
        }
        put(&len(self.outbox.len()));
        for row in &self.outbox {
            put(&row.principal.to_le_bytes());
            put(&row.time_ns.to_le_bytes());
            put(&len(usize::from(row.target_len)));
            put(row.target.get(..usize::from(row.target_len)).unwrap_or(&[]));
            put(&len(usize::from(row.details_len)));
            put(row
                .details
                .get(..usize::from(row.details_len))
                .unwrap_or(&[]));
            put(&row.ticket.map_or([0; 9], |t| {
                let mut b = [1; 9];
                b[1..].copy_from_slice(&t.to_le_bytes());
                b
            }));
            match row.end {
                None => put(&[0]),
                Some((gufi, address, from, to)) => {
                    put(&[1]);
                    put(&gufi.to_le_bytes());
                    put(&address.to_le_bytes());
                    put(&from);
                    put(&to);
                }
            }
        }
        put(&len(self.ends_recorded.len()));
        for (gufi, address, from, to) in &self.ends_recorded {
            put(&gufi.to_le_bytes());
            put(&address.to_le_bytes());
            put(from);
            put(to);
        }
        match self.tally {
            None => put(&[0]),
            Some(tally) => {
                put(&[1]);
                put(&tally.bind_abs.to_le_bytes());
                put(&tally.lost.to_le_bytes());
                put(&tally.first_ns.to_le_bytes());
                put(&tally.last_ns.to_le_bytes());
            }
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The oldest entry, the next to take effect: entries take effect in the order admitted.
    pub fn oldest(&self) -> Option<&PendingEntry> {
        self.rows.first()
    }

    /// The entry numbered `ticket`.
    pub fn entry(&self, ticket: u64) -> Option<&PendingEntry> {
        self.rows.iter().find(|row| row.ticket == ticket)
    }

    /// When the oldest entry was received, in nanoseconds of engine time.
    pub fn oldest_receipt_ns(&self) -> Option<i64> {
        self.rows.first().map(|row| row.event.receipt_ns)
    }

    /// Whether an entry on the flight at `address` waits.
    pub(crate) fn holds(&self, address: u32) -> bool {
        self.rows
            .iter()
            .any(|row| row.event.identity.aircraft_address == address)
    }

    pub(crate) fn next_ticket(&self) -> u64 {
        self.next_ticket
    }

    pub(crate) fn take_ticket(&mut self) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket = self.next_ticket.saturating_add(1);
        ticket
    }

    pub(crate) fn is_full(&self) -> bool {
        self.rows.len() >= MAX_PENDING_ENTRIES
    }

    /// Rows queued and not flushed.
    /// The rows the outbox has room allocated for.
    pub fn outbox_capacity(&self) -> usize {
        self.outbox.capacity()
    }

    pub fn outbox_len(&self) -> usize {
        self.outbox.len()
    }

    /// The absolute number the next queued row takes.
    pub fn next_abs(&self) -> u64 {
        self.flushed.saturating_add(self.outbox.len() as u64)
    }

    /// The absolute number of the first row not flushed.
    pub fn flushed(&self) -> u64 {
        self.flushed
    }

    /// The rows from absolute number `from` on, with their numbers.
    pub fn rows_from(&self, from: u64) -> impl Iterator<Item = (u64, &Queued)> {
        let base = self.flushed;
        self.outbox
            .iter()
            .enumerate()
            .map(move |(i, row)| (base.saturating_add(i as u64), row))
            .filter(move |(abs, _)| *abs >= from)
    }

    /// Whether `rows` more rows fit.
    pub(crate) fn has_room(&self, rows: usize) -> bool {
        self.outbox.len().saturating_add(rows) <= MAX_OUTBOX
    }

    /// Queues a controller's record. `Err` when the outbox is full; nothing is queued.
    pub(crate) fn queue_entry(&mut self, row: Queued) -> Result<u64, String> {
        if !self.has_room(1) {
            return Err(OUTBOX_FULL.into());
        }
        let abs = self.next_abs();
        self.outbox.push(row);
        Ok(abs)
    }

    /// Queues a record the engine makes by itself. When the outbox is full the record is counted
    /// as lost and the gap is marked before the next row that is queued, never dropped silently;
    /// `None` is returned.
    pub(crate) fn queue_engine(&mut self, row: Queued) -> Option<u64> {
        if self.has_room(1) {
            let abs = self.next_abs();
            self.outbox.push(row);
            return Some(abs);
        }
        let time = row.time_ns;
        let bind = self.next_abs();
        match self.tally.as_mut() {
            Some(tally) => {
                tally.lost = tally.lost.saturating_add(1);
                tally.last_ns = time;
            }
            None => {
                self.tally = Some(DropTally {
                    bind_abs: bind,
                    lost: 1,
                    first_ns: time,
                    last_ns: time,
                });
            }
        }
        None
    }

    /// The losses to mark before the row numbered `abs`, once.
    pub fn tally_for(&self, abs: u64) -> Option<DropTally> {
        self.tally.filter(|tally| tally.bind_abs == abs)
    }

    /// The loss tally still waiting for a row.
    pub fn tally(&self) -> Option<DropTally> {
        self.tally
    }

    /// The receipts of the writer for the rows the next flush takes (one per row, `None` for a
    /// row the writer did not write).
    pub fn note_receipts(&mut self, receipts: Vec<Option<Checkpoint>>) {
        self.receipts = Some(receipts);
    }

    /// What the end of the point-out between the two positions is doing.
    pub(crate) fn end_state(&self, key: EndKey) -> EndState {
        if self.ends_recorded.contains(&key) {
            EndState::Recorded
        } else if self.outbox.iter().any(|row| row.end == Some(key)) {
            EndState::Queued
        } else {
            EndState::None
        }
    }

    /// Takes the recorded end of the point-out out of the table: it is ending now.
    pub(crate) fn take_recorded_end(&mut self, key: EndKey) -> bool {
        match self.ends_recorded.iter().position(|known| *known == key) {
            Some(at) => {
                self.ends_recorded.remove(at);
                true
            }
            None => false,
        }
    }

    pub(crate) fn remove_entry(&mut self, ticket: u64) -> Option<PendingEntry> {
        let at = self.rows.iter().position(|row| row.ticket == ticket)?;
        Some(self.rows.remove(at))
    }

    /// Takes the first `records` rows onto the chain: the writer's receipts when the live session
    /// gave them, otherwise the replay's own appends. `lost` has bit `i` set when row `i` was
    /// not written (replay only; a live flush reads it from the receipts). The chain position of
    /// `audit` moves to the last row written. A row that fails to append in a replay is lost.
    pub(crate) fn flush(
        &mut self,
        audit: &mut AlertControlAudit,
        records: usize,
        lost: u64,
    ) -> Vec<Flushed> {
        let n = records.min(self.outbox.len());
        let receipts = self.receipts.take();
        let rows: Vec<Queued> = self.outbox.drain(..n).collect();
        let mut out = Vec::with_capacity(n);
        for (i, row) in rows.iter().enumerate() {
            let abs = self.flushed.saturating_add(i as u64);
            let mut sequence = None;
            match &receipts {
                Some(receipts) => {
                    if let Some(Some(checkpoint)) = receipts.get(i) {
                        audit.checkpoint = *checkpoint;
                        sequence = Some(checkpoint.count);
                    }
                }
                None => {
                    if let Some(tally) = self.tally.filter(|tally| tally.bind_abs == abs) {
                        crate::entry_audit::note_lost(
                            &audit.audit_log,
                            tally.lost,
                            tally.first_ns,
                            tally.last_ns,
                        );
                    }
                    let skipped = i < 64 && (lost >> i) & 1 == 1;
                    if skipped {
                        crate::entry_audit::note_lost(
                            &audit.audit_log,
                            1,
                            row.time_ns,
                            row.time_ns,
                        );
                    } else if let Ok((checkpoint, _)) = crate::entry_audit::append_queued(
                        &audit.audit_log,
                        audit.checkpoint,
                        *row.event(),
                    ) {
                        audit.checkpoint = checkpoint;
                        sequence = Some(checkpoint.count);
                    }
                }
            }
            if self.tally.is_some_and(|tally| tally.bind_abs == abs) {
                self.tally = None;
            }
            if let (Some(key), Some(_)) = (row.end, sequence) {
                if self.ends_recorded.len() < MAX_OUTBOX {
                    self.ends_recorded.push(key);
                }
            }
            out.push(Flushed {
                ticket: row.ticket,
                sequence,
            });
        }
        self.flushed = self.flushed.saturating_add(n as u64);
        out
    }
}
