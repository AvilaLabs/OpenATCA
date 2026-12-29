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

mod state;
pub(crate) use state::{pending_decode, pending_encode};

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

/// What a deferral that comes when the entries are already deferred is refused with.
pub const ENTRIES_ALREADY_DEFERRED: &str =
    "the entries are already deferred; the second deferral is refused and changes nothing";

/// The longest an entry waits for its record before it is refused: five seconds, about seven
/// times the worst fsync p95 measured under load (690 ms), and under the ten seconds after which
/// the console says a recording is late (`RECORDING_LATE_AFTER`).
pub const ENTRY_RECORD_LIMIT_NS: i64 = 5_000_000_000;

/// The longest details text a row holds in its own storage. An entry record is about 330 bytes
/// with an ordinary result; the longest result (a console limit refusal) adds 190; an area inhibit
/// of 32 vertices (the library's most) at the widest coordinates is about 1,030 bytes with the
/// longest reason and a refusal text. 2,048 holds all of those with room, so the table is
/// 256 rows of about 2.2 KiB, fixed when it is made. A record longer than this (a sector move
/// naming all 128 sectors is about 5,500 bytes) is held in a box of its own, up to what the chain
/// takes ([`oa_audit_core::DETAILS_CAPACITY`], 20,480): see [`MAX_LONG_BOXES`].
pub const ROW_DETAILS_MAX: usize = 2048;

/// How many boxes of long text (a row in the outbox, and the plan a held command keeps of it) may
/// be held at once. A long row in the outbox counts twice, for the plan its command will keep, so
/// eight long records may wait, each in the outbox and in a plan. 16 boxes of at most 20,480 bytes
/// are 320 KiB at the most, allocated only when a record is longer than a row. A long record that
/// finds no box is refused as an outbox with no room is.
pub const MAX_LONG_BOXES: usize = 16;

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

/// What a flight-data entry was checked against and what it will do, kept from admission to its
/// effect.
// A7.2: cold struct, size guard waived; at most MAX_PENDING_ENTRIES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchBody {
    pub(crate) event: NormalizedEvent,
    pub(crate) request: OperatorCommand,
    pub(crate) head: ui::QueuedIntent,
    pub(crate) stamp: Stamp,
    pub(crate) preview: String,
    pub(crate) new_value: Option<Prior>,
    pub(crate) effective: Intent,
    pub(crate) cutoff_ms: i64,
}

/// The command a table waits to take. One kind per family of commands that has a table of its own;
/// each family adds a case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldCommand {
    /// A conflict-alert or terrain-warning control (suppress, inhibit, acknowledge), or a command
    /// on the marked emergencies.
    Alert(crate::alert_control::AlertControlCommand),
    /// A hold entry, amendment, EFC change or cancel.
    Hold(crate::holds::HoldCommand),
    /// A sector move or undo.
    Sector(crate::sectors::SectorCommand),
    /// A special use area made ACTIVE or INACTIVE.
    Sua(crate::sua::SuaCommand),
    /// A sign-in, sign-out or relief at a position.
    SignIn(crate::signin::SignInCommand),
    /// A range, centre or viewing profile change.
    View(crate::liveview::ViewCommand),
    /// A track entry.
    Track(crate::track_control::TrackCommand),
    /// An entry to a neighbouring facility.
    Neighbour(crate::interfacility::NeighbourCommand),
}

/// The table a held command is applied to: two commands on one table are taken one at a time,
/// because the second is checked against what the first leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldTable {
    Alerts,
    /// The marked emergencies.
    Marks,
    Holds,
    Sectors,
    Sua,
    SignIn,
    Views,
    Tracks,
    Neighbours,
}

/// What a command is about: the table and a key within it (0 for the whole table). A command that
/// takes effect at once refuses every earlier held command on its subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subject {
    pub table: HeldTable,
    pub key: u64,
}

impl Subject {
    /// The whole of `table`.
    pub const fn whole(table: HeldTable) -> Self {
        Self { table, key: 0 }
    }

    /// Whether two commands on these subjects can undo one another: the same table, and the same
    /// key or either one the whole table.
    pub fn meets(self, other: Self) -> bool {
        self.table == other.table && (self.key == 0 || other.key == 0 || self.key == other.key)
    }
}

impl HeldCommand {
    /// Whether it returns a sector to legacy, which a failed session takes too (OA-MIG-503).
    pub(crate) fn is_rollback(&self) -> bool {
        matches!(self, Self::Sector(command) if command.request.is_rollback())
    }

    pub fn table(&self) -> HeldTable {
        match self {
            Self::Alert(command) if command.request.of_emergency_mark() => HeldTable::Marks,
            Self::Alert(_) => HeldTable::Alerts,
            Self::Hold(_) => HeldTable::Holds,
            Self::Sector(_) => HeldTable::Sectors,
            Self::Sua(_) => HeldTable::Sua,
            Self::SignIn(_) => HeldTable::SignIn,
            Self::View(_) => HeldTable::Views,
            Self::Track(_) => HeldTable::Tracks,
            Self::Neighbour(_) => HeldTable::Neighbours,
        }
    }

    /// Whether the command is dated before `clock`, the session clock, and so is refused as such.
    pub fn dated_before(&self, clock: Option<i64>) -> bool {
        let time = match self {
            Self::Alert(command) => i64::try_from(command.time_ns).ok(),
            Self::Hold(command) => Some(command.time_ns),
            Self::Sector(command) => Some(command.time_ns),
            Self::Sua(command) => Some(command.time_ns),
            Self::SignIn(command) => Some(command.time_ns),
            Self::View(command) => Some(command.time_ns),
            Self::Track(command) => Some(command.time_ns),
            Self::Neighbour(command) => Some(command.time_ns),
        };
        clock.zip(time).is_some_and(|(clock, time)| time < clock)
    }

    /// The position that entered the command.
    pub fn principal(&self) -> u64 {
        match self {
            Self::Alert(command) => command.principal,
            Self::Hold(command) => command.principal,
            Self::Sector(command) => command.principal,
            Self::Sua(command) => command.principal,
            Self::SignIn(command) => command.principal,
            Self::View(command) => command.principal,
            Self::Track(command) => command.principal,
            Self::Neighbour(command) => command.principal,
        }
    }

    /// What the command is about. Two alert controls are told apart further by what they ask
    /// ([`HeldCommand::undone_by`]).
    pub fn subject(&self) -> Subject {
        match self {
            Self::Alert(_) => Subject::whole(self.table()),
            // Every hold command, and every entry to a neighbour, waits for its record, so nothing
            // refuses one by subject; the whole table is the safe answer.
            Self::Hold(_) | Self::Neighbour(_) => Subject::whole(self.table()),
            Self::View(_) => Subject::whole(HeldTable::Views),
            // An entry that takes effect at once refuses every track entry held before it: the
            // flight an entry names is resolved when it is checked, so the whole table is the
            // subject.
            Self::Track(_) => Subject::whole(HeldTable::Tracks),
            Self::Sector(_) => Subject::whole(HeldTable::Sectors),
            // An ACTIVE takes effect at once and refuses what is held for the same area.
            // A sign-out takes effect at once and refuses what is held for the same position.
            Self::SignIn(command) => Subject {
                table: HeldTable::SignIn,
                key: command.principal.max(1),
            },
            Self::Sua(command) => Subject {
                table: HeldTable::Sua,
                key: crate::sua::subject_key(&command.request.id),
            },
        }
    }

    /// Whether `later`, entered after this command and taking effect at once, may undo it or be
    /// undone by it. `about` is what an alert control is about
    /// ([`crate::alert_control::AlertControlRequest::undone_by`]).
    pub(crate) fn undone_by(&self, later: &Self, about: &[u32]) -> bool {
        match (self, later) {
            (Self::Alert(held), Self::Alert(later)) => {
                held.request.undone_by(&later.request, about)
            }
            _ => self.subject().meets(later.subject()),
        }
    }
}

/// A command that waits for its record: its table is changed only when the record is on the chain
/// and the command is checked again against the table as it then is.
// A7.2: cold struct, size guard waived; at most MAX_PENDING_ENTRIES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub(crate) command: HeldCommand,
    /// The record the first pass queued for it, which the second pass must build again. `None`
    /// while an earlier command on the same table has not been applied or refused: the command is
    /// held as it was entered, unchecked, and has no record queued. It is checked, and its record
    /// queued, inside the input that applies or refuses the one before it.
    pub(crate) plan: Option<Queued>,
}

/// What an admitted entry is. A flight-data entry, the common kind, sits inline in the table's fixed
/// storage; a held command carries a planned record and is boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Dispatch(DispatchBody),
    Held(Box<Held>),
}

/// An entry admitted and waiting, kept from admission to its effect.
// A7.2: cold struct, size guard waived; at most MAX_PENDING_ENTRIES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingEntry {
    pub ticket: u64,
    pub state: EntryState,
    /// The absolute number of its record in the outbox (for a held command with no plan yet, the
    /// number its record will not have: it has none).
    pub record_abs: u64,
    pub(crate) body: Body,
}

/// One record of the outbox, in fixed storage: the principal, the role and action the chain
/// records it under, the time and the two texts.
// A7.2: cold struct, size guard waived; at most MAX_OUTBOX.
#[derive(Clone, PartialEq, Eq)]
pub struct Queued {
    principal: u64,
    role: Role,
    action: Action,
    time_ns: u64,
    target_len: u8,
    target: [u8; oa_audit_core::TARGET_CAPACITY],
    details: Details,
    /// The ticket whose record this is, while the entry waits for it.
    pub(crate) ticket: Option<u64>,
    /// The two positions of the point-out whose end this record is.
    pub(crate) end: Option<EndKey>,
}

/// The details text of a row: in the row's own storage, or in a box when it is longer.
// The inline form is the common one and lives in the table's fixed storage; boxing it would put an
// allocation on every row, and the table is allocated once at the start.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, PartialEq, Eq)]
enum Details {
    Inline {
        len: u16,
        bytes: [u8; ROW_DETAILS_MAX],
    },
    Long(Box<[u8]>),
}

impl Details {
    /// `text` in the row's own storage, or in a box when it is longer.
    fn of(text: &[u8]) -> Self {
        let mut bytes = [0u8; ROW_DETAILS_MAX];
        let len = u16::try_from(text.len()).ok();
        match (len, bytes.get_mut(..text.len())) {
            (Some(len), Some(to)) => {
                to.copy_from_slice(text);
                Self::Inline { len, bytes }
            }
            _ => Self::Long(Box::from(text)),
        }
    }

    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline { len, bytes } => bytes.get(..usize::from(*len)).unwrap_or(&[]),
            Self::Long(bytes) => bytes,
        }
    }
}

/// The row as its text, not its arrays: a held command's plan is in the table's digest as this.
impl std::fmt::Debug for Queued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Queued")
            .field("principal", &self.principal)
            .field("role", &self.role)
            .field("action", &self.action)
            .field("time_ns", &self.time_ns)
            .field(
                "target",
                &String::from_utf8_lossy(
                    self.target
                        .get(..usize::from(self.target_len))
                        .unwrap_or(&[]),
                ),
            )
            .field("details", &String::from_utf8_lossy(self.details.as_slice()))
            .field("ticket", &self.ticket)
            .field("end", &self.end)
            .finish()
    }
}

/// A row as the outbox hands it to a writer: its absolute number, the row, and the loss tally that
/// goes ahead of it.
pub(crate) type OutboxRow = (u64, Queued, Option<DropTally>);

impl Queued {
    /// The row for `event`; `Err` when its text is longer than a row holds.
    pub(crate) fn from_event(
        event: &Event,
        ticket: Option<u64>,
        end: Option<EndKey>,
    ) -> Result<Self, String> {
        let details_len = usize::from(event.details_len);
        let Some(text) = event.details.get(..details_len) else {
            return Err("entry record does not fit the outbox; REPORT TO TECHNICIAN".into());
        };
        let details = Details::of(text);
        let mut target = [0u8; oa_audit_core::TARGET_CAPACITY];
        target.copy_from_slice(&event.target);
        Ok(Self {
            principal: event.principal,
            role: event.role,
            action: event.action,
            time_ns: event.time_ns,
            target_len: event.target_len,
            target,
            details,
            ticket,
            end,
        })
    }

    /// The event the chain takes. It is 20 KiB: made on the writer thread or the replay's, not
    /// held.
    pub fn event(&self) -> Box<Event> {
        let mut details = [0u8; oa_audit_core::DETAILS_CAPACITY];
        let text = self.details.as_slice();
        let n = text.len().min(oa_audit_core::DETAILS_CAPACITY);
        if let (Some(to), Some(from)) = (details.get_mut(..n), text.get(..n)) {
            to.copy_from_slice(from);
        }
        Box::new(Event {
            principal: self.principal,
            role: self.role,
            action: self.action,
            target: self.target,
            target_len: self.target_len,
            time_ns: self.time_ns,
            details,
            details_len: u16::try_from(n).unwrap_or(u16::MAX),
        })
    }

    /// The details text of the record.
    pub(crate) fn details_text(&self) -> &str {
        core::str::from_utf8(self.details.as_slice()).unwrap_or("")
    }

    /// Whether the text is held in a box of its own.
    fn is_long(&self) -> bool {
        matches!(self.details, Details::Long(_))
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
    /// The row is the end of a point-out, which is tried again if it was not written.
    pub end: bool,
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
    /// The records of commands that took effect at once, queued and not yet flushed, whose loss
    /// the controller is told of (see [`PendingEntries::queue_fact`]). At most
    /// [`MAX_PENDING_ENTRIES`]; state, and in the digest.
    notices: Vec<Notice>,
    /// Alert end records that were queued and lost at the flush, not yet told to the strip: state
    /// and in the digest while not zero (see [`PendingEntries::take_ends_lost`]).
    ends_lost: u32,
    /// The records no one waited for that the chain did not take, since the session began: a
    /// refusal, the late refusal of an entry recorded as accepted, an expired take. Drawn on the
    /// strip as `ENTRY NOT AUDITED n` (OA-AUDIT-018); state, and in the digest while not zero.
    unrecorded: u64,
    /// The rule the records follow: under the old one the count above is not state and is not shown.
    rule: crate::input_log_audit::EntryRule,
    /// What each entry and notice came to, for the loop that shows the controller: the ticket and
    /// the text. Display only: no input reads it, it is not in the digest, and a live session
    /// takes it while a replay does not, so two tables are equal whatever it holds.
    display: Display,
    /// The receipt of each sign-in that took effect after waiting, for the console that saves the
    /// outgoing controller's preferences and shows the row as the direct path does. Display only,
    /// as `display` is.
    done: Done,
    /// The commands refused after their record landed, for the replay's list (see
    /// [`crate::entry_outcome`]). A view: not state, not in the digest, equal whatever it holds.
    unapplied: crate::entry_outcome::UnappliedList,
}

/// The record of a command that took effect without waiting for it, and what to tell the
/// controller if it is lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub(crate) ticket: u64,
    /// The text shown when the record is lost: what took effect and that it is not recorded.
    pub(crate) text: String,
    /// The record is the end of an alert control: its loss is counted on the strip
    /// ("ALERT END NOT AUDITED"), not shown as a row.
    pub(crate) end: bool,
}

/// The longest notice text kept: a console row's width of text.
pub const NOTICE_TEXT_MAX: usize = 160;

/// Results kept for the loop to show, at most [`MAX_DISPLAY`]; the oldest is dropped past that.
#[derive(Clone, Debug, Default)]
pub struct Display(Vec<(u64, String)>);

impl PartialEq for Display {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Display {}

/// What a command that waited came to, beyond its text, for a console that must do more than show
/// the text: the receipt of a sign-in, relief or sign-out. At most [`MAX_DISPLAY`].
#[derive(Clone, Debug, Default)]
pub struct Done(Vec<(u64, Box<crate::signin::SignInReceipt>)>);

impl PartialEq for Done {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Done {}

/// Results held for the loop to show: twice the entries that can wait, since one pass may find
/// every waiting entry resolved and admit as many again. A loop that takes them each pass never
/// reaches it; a session no loop serves drops the oldest.
pub const MAX_DISPLAY: usize = MAX_PENDING_ENTRIES * 2;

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
            notices: {
                let mut notices = Vec::with_capacity(MAX_PENDING_ENTRIES);
                notices.extend(self.notices.iter().cloned());
                notices
            },
            ends_lost: self.ends_lost,
            unrecorded: self.unrecorded,
            rule: self.rule,
            display: {
                let mut kept = Vec::with_capacity(MAX_DISPLAY);
                kept.extend(self.display.0.iter().cloned());
                Display(kept)
            },
            done: {
                let mut kept = Vec::with_capacity(MAX_DISPLAY);
                kept.extend(self.done.0.iter().cloned());
                Done(kept)
            },
            unapplied: self.unapplied.clone(),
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
            notices: Vec::with_capacity(MAX_PENDING_ENTRIES),
            ends_lost: 0,
            unrecorded: 0,
            rule: crate::input_log_audit::EntryRule::Now,
            display: Display(Vec::with_capacity(MAX_DISPLAY)),
            done: Done(Vec::with_capacity(MAX_DISPLAY)),
            unapplied: crate::entry_outcome::UnappliedList::new(),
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
            // A record a controller's entry makes is under the role and action the table was made
            // for; any other is marked, so the bytes of a table that holds none are unchanged.
            if (row.role, row.action) != (Role::Operate, Action::ControllerEntry) {
                put(&[0xFE, row.role as u8, row.action as u8]);
            }
            put(&row.time_ns.to_le_bytes());
            put(&len(usize::from(row.target_len)));
            put(row.target.get(..usize::from(row.target_len)).unwrap_or(&[]));
            put(&len(row.details.as_slice().len()));
            put(row.details.as_slice());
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
        // Present only while a notice waits, so a table that has none keeps its bytes.
        if !self.notices.is_empty() {
            put(b"notices");
            put(&len(self.notices.len()));
            for notice in &self.notices {
                put(&notice.ticket.to_le_bytes());
                put(notice.text.as_bytes());
                put(&[u8::from(notice.end)]);
            }
        }
        if self.ends_lost != 0 {
            put(b"ends_lost");
            put(&self.ends_lost.to_le_bytes());
        }
        if self.unrecorded != 0 && !self.follows_old_rule() {
            put(b"unrecorded");
            put(&self.unrecorded.to_le_bytes());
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
        self.rows.iter().find_map(|row| match &row.body {
            Body::Dispatch(body) => Some(body.event.receipt_ns),
            Body::Held(_) => None,
        })
    }

    /// Whether an entry on the flight at `address` waits.
    pub(crate) fn holds(&self, address: u32) -> bool {
        self.rows.iter().any(|row| match &row.body {
            Body::Dispatch(body) => body.event.identity.aircraft_address == address,
            Body::Held(_) => false,
        })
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

    /// Whether `row` may be queued: a row in its own storage always may; a long one needs a box
    /// free (see [`MAX_LONG_BOXES`]).
    fn long_room(&self, row: &Queued) -> bool {
        if !row.is_long() {
            return true;
        }
        let in_outbox = self.outbox.iter().filter(|queued| queued.is_long()).count();
        let in_plans = self
            .rows
            .iter()
            .filter(|entry| {
                matches!(&entry.body, Body::Held(held)
                    if held.plan.as_ref().is_some_and(Queued::is_long))
            })
            .count();
        // Each row in the outbox counts for the plan its command will keep, and this one is one more.
        in_outbox
            .saturating_add(1)
            .saturating_mul(2)
            .saturating_add(in_plans)
            <= MAX_LONG_BOXES
    }

    /// Queues a controller's record. `Err` when the outbox is full; nothing is queued.
    pub(crate) fn queue_entry(&mut self, row: Queued) -> Result<u64, String> {
        if !self.has_room(1) || !self.long_room(&row) {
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
        if self.has_room(1) && self.long_room(&row) {
            let abs = self.next_abs();
            self.outbox.push(row);
            return Some(abs);
        }
        self.count_loss(row.time_ns);
        None
    }

    /// Counts one record that was never queued as lost, to be marked as a gap before the next row.
    pub(crate) fn count_loss(&mut self, time_ns: u64) {
        let bind = self.next_abs();
        match self.tally.as_mut() {
            Some(tally) => {
                tally.lost = tally.lost.saturating_add(1);
                tally.last_ns = time_ns;
            }
            None => {
                self.tally = Some(DropTally {
                    bind_abs: bind,
                    lost: 1,
                    first_ns: time_ns,
                    last_ns: time_ns,
                });
            }
        }
    }

    /// Whether an alert end record can be queued with its notice now: a row and a notice slot are
    /// free. One that cannot is kept by its caller and tried again, and nothing is counted lost.
    pub(crate) fn has_end_room(&self) -> bool {
        self.has_room(1) && self.notices.len() < MAX_PENDING_ENTRIES
    }

    /// The tickets of the held commands that `later`, which takes effect at once and is about
    /// `about`, is against, oldest first; with `principal`, only those that position entered.
    pub(crate) fn held_against(
        &self,
        later: &HeldCommand,
        about: &[u32],
        principal: Option<u64>,
    ) -> Vec<u64> {
        self.rows
            .iter()
            .filter(|row| match &row.body {
                Body::Held(held) => {
                    held.command.undone_by(later, about)
                        && principal.is_none_or(|unit| held.command.principal() == unit)
                }
                Body::Dispatch(_) => false,
            })
            .map(|row| row.ticket)
            .collect()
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

    /// Whether a command of `table` waits, planned or not.
    pub(crate) fn holds_table(&self, table: HeldTable) -> bool {
        self.rows.iter().any(|row| match &row.body {
            Body::Held(held) => held.command.table() == table,
            Body::Dispatch(_) => false,
        })
    }

    /// Whether a command of `table` is checked and has its record queued.
    pub(crate) fn planned_on(&self, table: HeldTable) -> bool {
        self.rows.iter().any(|row| match &row.body {
            Body::Held(held) => held.command.table() == table && held.plan.is_some(),
            Body::Dispatch(_) => false,
        })
    }

    /// The ticket of the oldest command of `table` that has no plan yet, if any.
    pub(crate) fn next_unplanned(&self, table: HeldTable) -> Option<u64> {
        self.rows.iter().find_map(|row| match &row.body {
            Body::Held(held) if held.command.table() == table && held.plan.is_none() => {
                Some(row.ticket)
            }
            _ => None,
        })
    }

    /// Queues the record of a command that takes effect at once (it brings a warning back, it is
    /// an alert end, or it is a refusal) and is not waited for. With a `notice` the record keeps a
    /// ticket until it is flushed, and if it was lost then the controller is told (see
    /// [`PendingEntries::take_notice`]). `false` when the outbox is full: the record is counted
    /// as lost and marked as a gap, and the command goes on.
    pub(crate) fn queue_fact(&mut self, mut row: Queued, notice: Option<(&str, bool)>) -> bool {
        if let Some((text, end)) = notice {
            if self.notices.len() < MAX_PENDING_ENTRIES && self.has_room(1) {
                let ticket = self.take_ticket();
                let mut kept = String::with_capacity(NOTICE_TEXT_MAX);
                kept.extend(text.chars().take(NOTICE_TEXT_MAX));
                self.notices.push(Notice {
                    ticket,
                    text: kept,
                    end,
                });
                row.ticket = Some(ticket);
            }
        }
        self.queue_engine(row).is_some()
    }

    /// Gives the newest notice the text `text`, where it still has the one it was queued with: what
    /// the entry came to was not known then.
    pub(crate) fn retell(&mut self, queued: &str, text: &str) {
        if let Some(notice) = self.notices.last_mut().filter(|n| n.text == queued) {
            notice.text.clear();
            notice.text.extend(text.chars().take(NOTICE_TEXT_MAX));
        }
    }

    /// Takes the notice of `ticket` out of the table, if it is one: its row was flushed.
    pub(crate) fn take_notice(&mut self, ticket: u64) -> Option<Notice> {
        let at = self
            .notices
            .iter()
            .position(|known| known.ticket == ticket)?;
        Some(self.notices.remove(at))
    }

    /// Counts one alert end record lost at the flush.
    pub(crate) fn note_end_lost(&mut self) {
        self.ends_lost = self.ends_lost.saturating_add(1);
    }

    /// The alert end records lost at flushes since this was last called.
    pub(crate) fn take_ends_lost(&mut self) -> u32 {
        std::mem::take(&mut self.ends_lost)
    }

    /// The rule the records follow from here on.
    pub(crate) fn set_rule(&mut self, rule: crate::input_log_audit::EntryRule) {
        self.rule = rule;
    }

    /// Whether this is the replay of a log that ran under the old rule (OA-REG-077).
    pub(crate) fn follows_old_rule(&self) -> bool {
        self.rule == crate::input_log_audit::EntryRule::Before
    }

    /// Counts one record no one waited for that the chain did not take.
    pub(crate) fn note_unrecorded(&mut self) {
        self.unrecorded = self.unrecorded.saturating_add(1);
    }

    /// The records no one waited for that the chain did not take, since the session began.
    pub(crate) fn unrecorded(&self) -> u64 {
        self.unrecorded
    }

    /// Notes what the entry or notice `ticket` came to, for the loop that shows the controller.
    pub(crate) fn note_display(&mut self, ticket: u64, text: String) {
        if self.display.0.len() >= MAX_DISPLAY {
            self.display.0.remove(0);
        }
        self.display.0.push((ticket, text));
    }

    /// Keeps the receipt of the sign-in that took effect under `ticket`.
    pub(crate) fn note_done(&mut self, ticket: u64, receipt: crate::signin::SignInReceipt) {
        if self.done.0.len() >= MAX_DISPLAY {
            self.done.0.remove(0);
        }
        self.done.0.push((ticket, Box::new(receipt)));
    }

    /// The receipts of the sign-ins that took effect since this was last called, oldest first.
    pub fn take_done(&mut self) -> Vec<(u64, Box<crate::signin::SignInReceipt>)> {
        self.done.0.drain(..).collect()
    }

    /// What each entry and notice came to since this was last called, oldest first.
    pub fn take_display(&mut self) -> Vec<(u64, String)> {
        self.display.0.drain(..).collect()
    }

    pub(crate) fn remove_entry(&mut self, ticket: u64) -> Option<PendingEntry> {
        let at = self.rows.iter().position(|row| row.ticket == ticket)?;
        Some(self.rows.remove(at))
    }

    /// As [`PendingEntries::remove_entry`], for an entry that is refused for `reason`: when its
    /// record is on the chain it is noted for the list of commands that were recorded and did not
    /// take effect.
    pub(crate) fn remove_refused(&mut self, ticket: u64, reason: &str) -> Option<PendingEntry> {
        let entry = self.remove_entry(ticket)?;
        self.unapplied.note_refused(&entry, reason);
        Some(entry)
    }

    /// The flush wrote the record of `ticket` at `sequence` or did not write it.
    pub(crate) fn unapplied_flushed(&mut self, ticket: u64, sequence: Option<u64>) {
        self.unapplied.flushed(ticket, sequence);
    }

    /// The commands whose record is on the chain and that did not take effect: those refused
    /// after it, oldest first, then those still waiting for an outcome, in the order of their
    /// records, and the count of the refused the list let go. After a replay that ends with the
    /// entries still waiting, those are the ones the session ended on.
    pub fn unapplied(&self) -> (Vec<crate::entry_outcome::Unapplied>, u64) {
        let (refused, omitted) = self.unapplied.refused();
        let mut list: Vec<_> = refused.cloned().collect();
        let mut waiting: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| {
                crate::entry_outcome::describe(row, crate::entry_outcome::Why::NoOutcome)
            })
            .collect();
        waiting.sort_by_key(|entry| entry.sequence);
        list.extend(waiting);
        (list, omitted)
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
                end: row.end.is_some(),
            });
        }
        self.flushed = self.flushed.saturating_add(n as u64);
        out
    }
}
