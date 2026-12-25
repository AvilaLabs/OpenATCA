//! Holds on the session (shell, I10): a controller's hold entries, amendments, EFC changes and
//! cancels, taken from one named principal and recorded in the audit log before they take effect.
//! The library (`oa_hold`) owns the rules and the due order; this module checks the principal,
//! asks the library on a copy of the table, appends the audit record and only then keeps the copy.
//!
//! * The limits come from the caller (`--hold-efc-warn-s`, `--hold-max-efc-ahead-s`), both or
//!   neither. Without them there is no table, nothing is reserved and every command is refused
//!   with [`NOT_CONFIGURED`].
//! * The library names a flight by a `u64`. The flight table has none that is never reused, so a
//!   fixed table here maps the full flight key to a number from one counter that is never given
//!   twice in the session. Both follow the commands only, so a replay gives the same numbers.
//! * A hold whose flight leaves the flight table stays listed and is marked flight gone. Only a
//!   cancel removes it.
//! * Memory reserved when the limits are given: the library table (1,024 holds of about 80 bytes)
//!   and the handle table (1,024 of 80 bytes), about 160 KiB in one box. A command copies both
//!   and nothing else. A query copies the library table (the library counts its own refusals, and
//!   a query is not state) and allocates a list of at most 1,024 lines of 64 bytes for that one
//!   query. The watch of the time to the fix ([`crate::hold_watch`]) keeps one row of about 80
//!   bytes a hold, reserved as holds are entered. Work: a command is one scan of 1,024 handles and
//!   one library call (at most 1,024 holds); a query is one sort of at most 1,024 holds and one binary search per line.

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::hold_fix_time::FixTime;
use crate::hold_watch::HoldWatch;
use oa_audit_core::{Action, Event};
use oa_flight::FlightKey;
use oa_hold::{
    AuditOp, AuditRecord, Config, ConfigError, Due, DueState, Efc, FixId, HoldEntry, HoldTable,
    Leg, Refusal, StackEntry, StackFlag, Turn, MAX_HOLDS,
};
use std::fmt::Write as _;

mod state;
pub(crate) use state::{hold_session_decode, hold_session_encode};

/// The reason every command gets when the run gave no limits.
pub const NOT_CONFIGURED: &str =
    "hold limits not configured; start with --hold-efc-warn-s and --hold-max-efc-ahead-s";

/// One hour, one minute and one day in nanoseconds.
const HOUR_NS: i64 = 3_600_000_000_000;
const MINUTE_NS: i64 = 60_000_000_000;
const DAY_NS: i64 = 86_400_000_000_000;

/// What the controller entered for a hold, without the flight.
// A7.2: cold struct, size guard waived; one operator command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldFields {
    pub fix: FixId,
    pub course_deg: u16,
    pub turn: Turn,
    pub leg: Leg,
    pub altitude_ft: Option<i32>,
    pub efc: Efc,
}

/// What a command asks for. `version` is the version the controller believes is current.
// A7.2: cold enum, size guard waived; one operator command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldRequest {
    Enter {
        flight: FlightKey,
        fields: HoldFields,
    },
    Amend {
        flight: FlightKey,
        version: u64,
        fields: HoldFields,
    },
    ReviseEfc {
        flight: FlightKey,
        version: u64,
        efc_ns: i64,
    },
    WithdrawEfc {
        flight: FlightKey,
        version: u64,
    },
    Cancel {
        flight: FlightKey,
        version: u64,
    },
}

impl HoldRequest {
    fn flight(&self) -> &FlightKey {
        match self {
            Self::Enter { flight, .. }
            | Self::Amend { flight, .. }
            | Self::ReviseEfc { flight, .. }
            | Self::WithdrawEfc { flight, .. }
            | Self::Cancel { flight, .. } => flight,
        }
    }

    fn op(&self) -> &'static str {
        match self {
            Self::Enter { .. } => "enter",
            Self::Amend { .. } => "amend",
            Self::ReviseEfc { .. } => "revise-efc",
            Self::WithdrawEfc { .. } => "withdraw-efc",
            Self::Cancel { .. } => "cancel",
        }
    }
}

/// One operator command: who, when, what. The time is the session clock at the entry, in
/// nanoseconds since the epoch.
// A7.2: cold struct, size guard waived; one operator command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldCommand {
    pub principal: u64,
    pub time_ns: i64,
    pub request: HoldRequest,
}

/// An accepted command.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldReceipt {
    pub op: AuditOp,
    /// The number the library knows the flight by.
    pub handle: u64,
    /// The hold's version after the command; the version it had for a cancel.
    pub version: u64,
    /// Sequence of the audit record appended before the command took effect.
    pub audit_sequence: u64,
}

/// A refused command and why.
// A7.2: cold struct, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldRefusal {
    pub reason: String,
    /// True when an audit record of the refusal was appended.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> HoldRefusal {
    HoldRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// The controller-facing reason for each library refusal. No wildcard: a new one does not
/// compile until it has its words.
pub fn refusal_text(reason: Refusal) -> &'static str {
    match reason {
        Refusal::UnknownHold => "the flight has no hold; enter the hold first",
        Refusal::StaleVersion => {
            "the hold has changed since the version given; enter HOLDS and try again"
        }
        Refusal::VersionExhausted => "hold version numbers are exhausted; REPORT TO TECHNICIAN",
        Refusal::TimeWentBack => {
            "the command is dated before the hold's last change; REPORT TO TECHNICIAN"
        }
        Refusal::NothingToWithdraw => "the hold has no EFC to withdraw",
        Refusal::HoldAlreadyExists => "the flight already has a hold; amend it",
        Refusal::FixNotStated => "the fix is not stated; give the fix",
        Refusal::CourseOutOfRange => "the inbound course is not 1 to 360",
        Refusal::LegZero => "the leg is zero; give a leg above zero",
        Refusal::EfcLostByAmend => "the amendment would drop the EFC; withdraw it instead",
        Refusal::EfcNotAfterEntry => "the EFC is not after the time of the entry; give a later EFC",
        Refusal::EfcTooFarAhead => "the EFC is beyond the limit ahead; give an earlier EFC",
        Refusal::TableFull => "the table of holds is full; REPORT TO TECHNICIAN",
        Refusal::NowBeforeLastChange => "the clock is before the last change; REPORT TO TECHNICIAN",
        Refusal::OutputTooShort => "the list does not fit its buffer; REPORT TO TECHNICIAN",
    }
}

/// The text of a configuration fault, by name.
pub fn config_error_text(error: ConfigError) -> &'static str {
    match error {
        ConfigError::EfcWarnNotPositive => "hold EFC warning time must be positive",
        ConfigError::EfcWarnTooLarge => {
            "hold EFC warning time is over one day; give one day or less"
        }
        ConfigError::MaxEfcAheadNotPositive => "hold limit for an EFC ahead must be positive",
        ConfigError::MaxEfcAheadTooLarge => {
            "hold limit for an EFC ahead is over one day; give one day or less"
        }
    }
}

const BLANK_KEY: FlightKey = FlightKey {
    gufi: 0,
    callsign: [0; 8],
    dep: [0; 12],
    arr: [0; 12],
    kind: 0,
};

/// A flight with a hold: the number the library has for it, its full key, and the name the data
/// block showed when the hold was entered (kept so a flight that has gone can still be named).
#[derive(Clone, Copy)]
struct Handle {
    handle: u64,
    key: FlightKey,
    ident: [u8; 8],
}

const BLANK_HANDLE: Handle = Handle {
    handle: 0,
    key: BLANK_KEY,
    ident: [0; 8],
};

/// What a command changes: the library's table and the numbers it uses. Copied for the trial.
#[derive(Clone)]
struct HoldState {
    table: HoldTable,
    /// Ascending by `handle`, because a number is given once and never again.
    handles: [Handle; MAX_HOLDS],
    len: usize,
    /// The next number to give; from 1, so 0 names no flight.
    next_handle: u64,
}

/// The session's holds. Present only when the run gave both limits.
// A7.2: one per controller room, not a hot record, size guard waived
#[derive(Clone)]
pub struct HoldSession {
    state: HoldState,
    watch: HoldWatch,
}

/// How the flight table answers for one key: the name its data block shows, or `None` when the
/// flight is not in the table.
pub type FlightLookup<'a> = &'a dyn Fn(&FlightKey) -> Option<[u8; 8]>;

impl HoldSession {
    /// An empty session on the caller's limits, or the first fault in them.
    pub fn new(config: Config) -> Result<Box<Self>, String> {
        let table = HoldTable::new(config).map_err(|e| config_error_text(e).to_owned())?;
        Ok(Box::new(Self {
            state: HoldState {
                table,
                handles: [BLANK_HANDLE; MAX_HOLDS],
                len: 0,
                next_handle: 1,
            },
            watch: HoldWatch::default(),
        }))
    }

    /// How many holds there are.
    pub fn len(&self) -> usize {
        self.state.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.table.is_empty()
    }

    /// The version the flight's hold has now, or 0 when it has none: what a console entry names
    /// as the version it believes current.
    pub fn version_of(&self, key: &FlightKey) -> u64 {
        self.state
            .handle_of(key)
            .and_then(|handle| self.state.table.get(handle))
            .map_or(0, |hold| hold.version)
    }
}

impl HoldState {
    fn live(&self) -> &[Handle] {
        self.handles.get(..self.len).unwrap_or(&[])
    }

    fn handle_of(&self, key: &FlightKey) -> Option<u64> {
        self.live().iter().find(|h| h.key == *key).map(|h| h.handle)
    }

    fn by_handle(&self, handle: u64) -> Option<&Handle> {
        let at = self
            .live()
            .binary_search_by_key(&handle, |h| h.handle)
            .ok()?;
        self.handles.get(at)
    }

    fn insert(&mut self, handle: Handle) -> Result<(), String> {
        let slot = self
            .handles
            .get_mut(self.len)
            .ok_or("the table of hold flights is full")?;
        *slot = handle;
        self.len = self.len.saturating_add(1);
        self.next_handle = handle.handle.saturating_add(1);
        Ok(())
    }

    fn remove(&mut self, handle: u64) {
        let Ok(at) = self.live().binary_search_by_key(&handle, |h| h.handle) else {
            return;
        };
        // `at < len <= MAX_HOLDS`, so both ranges are inside the array.
        self.handles.copy_within(at.saturating_add(1)..self.len, at);
        self.len = self.len.saturating_sub(1);
        if let Some(slot) = self.handles.get_mut(self.len) {
            *slot = BLANK_HANDLE;
        }
    }
}

fn entry_of(handle: u64, fields: &HoldFields) -> HoldEntry {
    HoldEntry {
        flight: handle,
        fix: fields.fix,
        course_deg: fields.course_deg,
        turn: fields.turn,
        leg: fields.leg,
        altitude_ft: fields.altitude_ft,
        efc: fields.efc,
    }
}

/// Applies the command to the state. The flight of an enter must be in the flight table.
fn apply(
    state: &mut HoldState,
    lookup: FlightLookup<'_>,
    cmd: &HoldCommand,
) -> Result<AuditRecord, String> {
    let (p, t) = (cmd.principal, cmd.time_ns);
    let known = state.handle_of(cmd.request.flight());
    // A flight with no hold is handle 0, which the library answers as "no hold".
    let handle = known.unwrap_or(0);
    let result = match &cmd.request {
        HoldRequest::Enter { flight, fields } => {
            let ident = lookup(flight).ok_or("the flight is not in the flight table")?;
            let new = known.is_none();
            let handle = known.unwrap_or(state.next_handle);
            if new && handle == u64::MAX {
                return Err("hold flight numbers are exhausted; REPORT TO TECHNICIAN".into());
            }
            let record = state.table.enter(&entry_of(handle, fields), p, t);
            if record.is_ok() && new {
                state.insert(Handle {
                    handle,
                    key: *flight,
                    ident,
                })?;
            }
            record
        }
        HoldRequest::Amend {
            version, fields, ..
        } => state.table.amend(&entry_of(handle, fields), *version, p, t),
        HoldRequest::ReviseEfc {
            version, efc_ns, ..
        } => state.table.revise_efc(handle, *version, *efc_ns, p, t),
        HoldRequest::WithdrawEfc { version, .. } => {
            state.table.withdraw_efc(handle, *version, p, t)
        }
        HoldRequest::Cancel { version, .. } => {
            let record = state.table.cancel(handle, *version, p, t);
            if record.is_ok() {
                state.remove(handle);
            }
            record
        }
    };
    result.map_err(|reason| refusal_text(reason).to_owned())
}

pub(crate) use oa_relief::text::clean;

/// A fix as the controller typed it: the bytes up to the first zero.
pub fn fix_text(fix: &FixId) -> String {
    let end = fix.iter().position(|b| *b == 0).unwrap_or(fix.len());
    clean(&String::from_utf8_lossy(fix.get(..end).unwrap_or(&[])), 8)
}

fn leg_text(leg: Leg) -> String {
    match leg {
        Leg::TimeS(s) => format!("{s}S"),
        Leg::DistanceTenthNm(t) => format!("{}.{}NM", t / 10, t % 10),
    }
}

fn efc_text(efc: Efc) -> String {
    match efc {
        Efc::At(ns) => time_of_day(ns),
        Efc::NotStated => "NONE".into(),
    }
}

/// `HHMMZ`, the time of day of a session clock reading.
fn time_of_day(ns: i64) -> String {
    let day = ns.rem_euclid(DAY_NS);
    format!("{:02}{:02}Z", day / HOUR_NS, day % HOUR_NS / MINUTE_NS)
}

/// The first time of day `hour:minute` strictly after `now_ns`, on the session clock. The clock is
/// the recorded cutoff time, never the wall clock. `None` when the time does not exist.
pub fn next_time_of_day(now_ns: i64, hour: u8, minute: u8) -> Option<i64> {
    if hour > 23 || minute > 59 {
        return None;
    }
    let start = now_ns.checked_sub(now_ns.rem_euclid(DAY_NS))?;
    let today = start
        .checked_add(i64::from(hour).checked_mul(HOUR_NS)?)?
        .checked_add(i64::from(minute).checked_mul(MINUTE_NS)?)?;
    if today > now_ns {
        Some(today)
    } else {
        today.checked_add(DAY_NS)
    }
}

fn fields_detail(out: &mut String, fields: &HoldFields) {
    let _ = write!(
        out,
        "fix\t{}\ncourse_deg\t{}\nturn\t{}\nleg\t{}\n",
        fix_text(&fields.fix),
        fields.course_deg,
        match fields.turn {
            Turn::Right => "right",
            Turn::Left => "left",
        },
        leg_text(fields.leg)
    );
    match fields.altitude_ft {
        Some(ft) => {
            let _ = writeln!(out, "altitude_ft\t{ft}");
        }
        None => out.push_str("altitude_ft\tnone\n"),
    }
    match fields.efc {
        Efc::At(ns) => {
            let _ = writeln!(out, "efc_ns\t{ns}");
        }
        Efc::NotStated => out.push_str("efc_ns\tnone\n"),
    }
}

fn audit_event(
    role: oa_audit_core::Role,
    cmd: &HoldCommand,
    time_ns: u64,
    outcome: Result<&AuditRecord, &str>,
) -> Result<Event, String> {
    let key = cmd.request.flight();
    let mut details = String::from("HOLD-V1\n");
    let _ = write!(
        details,
        "op\t{}\nprincipal\t{}\nflight_gufi\t{:032x}\nflight_kind\t{}\n",
        cmd.request.op(),
        cmd.principal,
        key.gufi,
        key.kind
    );
    match &cmd.request {
        HoldRequest::Enter { fields, .. } => fields_detail(&mut details, fields),
        HoldRequest::Amend {
            version, fields, ..
        } => {
            let _ = writeln!(details, "version\t{version}");
            fields_detail(&mut details, fields);
        }
        HoldRequest::ReviseEfc {
            version, efc_ns, ..
        } => {
            let _ = write!(details, "version\t{version}\nefc_ns\t{efc_ns}\n");
        }
        HoldRequest::WithdrawEfc { version, .. } | HoldRequest::Cancel { version, .. } => {
            let _ = writeln!(details, "version\t{version}");
        }
    }
    match outcome {
        Ok(record) => {
            let _ = write!(
                details,
                "result\taccepted\nversion_before\t{}\nversion_after\t{}\n",
                record.version_before, record.version_after
            );
        }
        Err(reason) => {
            let _ = write!(
                details,
                "result\trefused\nrefusal\t{}\n",
                clean(reason, 160)
            );
        }
    }
    let target_text = format!("HOLD GUFI {:032x}", key.gufi);
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("hold audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("hold audit details: {error:?}"))?;
    let event = Event {
        principal: cmd.principal,
        role,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("hold audit event: {error:?}"))?;
    Ok(event)
}

/// Runs one command and appends its record at once (a session that does not defer entry
/// records). See [`run_with`].
pub(crate) fn run(
    session: &mut Option<Box<HoldSession>>,
    clock_ns: Option<i64>,
    lookup: FlightLookup<'_>,
    audit: &mut AlertControlAudit,
    cmd: &HoldCommand,
    lost: &mut u64,
) -> Result<HoldReceipt, HoldRefusal> {
    let mut sink = crate::entry_held::Sink::direct();
    let ran = run_with(session, clock_ns, lookup, audit, cmd, &mut sink);
    *lost = lost.saturating_add(sink.lost());
    match ran {
        Ok(Pass::Done(receipt)) => Ok(receipt),
        Ok(Pass::Queued) => Err(refuse(crate::entry_held::DIRECT_QUEUED)),
        Err(refusal) => Err(refusal),
    }
}

/// Runs one command. `clock_ns` is the session clock (a command may not be dated before it).
/// The refusals in order: no chain; principal or time not positive; principal not allowed; time in
/// a sealed window (these are not audited, for there is no role to record or no chain to record
/// on); then, each audited as refused, no limits given, a time before the session clock, and the
/// library's own. The record goes where `sink` says: on the chain now, or queued with the command
/// waiting (pass 1), or compared with the record admitted (pass 2).
pub(crate) fn run_with(
    session: &mut Option<Box<HoldSession>>,
    clock_ns: Option<i64>,
    lookup: FlightLookup<'_>,
    audit: &mut AlertControlAudit,
    cmd: &HoldCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<HoldReceipt>, HoldRefusal> {
    if cmd.principal == 0 || cmd.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .map_err(|error| {
                refuse(format!(
                    "hold principal refused: {error:?}; REPORT TO TECHNICIAN"
                ))
            })?;
    let time_ns = u64::try_from(cmd.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(cmd.time_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let tried = match session.as_deref() {
        None => Err(NOT_CONFIGURED.to_owned()),
        Some(_) if !sink.skips_clock() && clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        Some(live) => {
            let mut trial = Box::new(live.state.clone());
            // A refusal is counted in the table the library keeps; the count stays with the copy.
            let applied = apply(&mut trial, lookup, cmd);
            Ok((trial, applied))
        }
    };
    let (trial, outcome) = match tried {
        Ok((trial, applied)) => (Some(trial), applied),
        Err(reason) => (None, Err(reason)),
    };
    let event = audit_event(role, cmd, time_ns, outcome.as_ref().map_err(String::as_str))
        .map_err(refuse)?;
    // The record is appended before the command takes effect; a record that is only queued (pass
    // 1) leaves the table as it is.
    let landing = match &outcome {
        Ok(_) => sink.land(audit, event, |reason| {
            audit_event(role, cmd, time_ns, Err(reason)).ok()
        }),
        Err(_) => match sink.append(audit, event, Record::Refusal) {
            Append::Recorded { .. } | Append::Queued => Landing::Queued,
            Append::Failed(error) => Landing::Failed(error),
        },
    };
    let audit_sequence = match landing {
        Landing::Recorded(sequence) => sequence,
        Landing::Waiting => return Ok(Pass::Queued),
        Landing::Queued => AUDIT_QUEUED,
        Landing::Lost => AUDIT_NOT_RECORDED,
        Landing::Refused { reason, audited } => return Err(HoldRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(_) => refuse(format!(
                    "hold audit append: {error:?}; REPORT TO TECHNICIAN"
                )),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    if let (Some(live), Some(trial)) = (session.as_deref_mut(), trial) {
        live.state = *trial;
    }
    match outcome {
        Ok(record) => Ok(Pass::Done(HoldReceipt {
            op: record.op,
            handle: record.flight,
            version: record.version_after,
            audit_sequence,
        })),
        Err(reason) => Err(HoldRefusal {
            reason,
            audited: true,
        }),
    }
}

/// The refusal record of a command that was held and is refused before or after it took effect, as
/// the family writes it, from the command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    cmd: &HoldCommand,
    reason: &str,
) -> Option<Event> {
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .ok()?;
    let time_ns = u64::try_from(cmd.time_ns).ok()?;
    audit_event(role, cmd, time_ns, Err(reason)).ok()
}

/// The picture of the holds at one clock reading.
// A7.2: cold struct, size guard waived; one per query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldList {
    pub holds: u32,
    pub passed: u32,
    pub due: u32,
    pub gone: u32,
    /// One line per hold, in the due order of the library.
    pub lines: Vec<String>,
    /// The time to the fix of each line, for the console alone.
    times: Vec<String>,
}

impl HoldList {
    /// The lines as `HOLDS` shows them, each with the time to its fix.
    pub(crate) fn timed(&self) -> Vec<String> {
        let rows = self.lines.iter().zip(&self.times);
        rows.map(|(line, time)| format!("{line} {time}").trim_end().to_owned())
            .collect()
    }

    /// The one row for the picture: how many holds, how many EFC passed, how many due, and how
    /// many flights are gone when any. `None` when there are no holds.
    pub fn row(&self) -> Option<String> {
        if self.holds == 0 {
            return None;
        }
        let mut text = format!(
            "HOLDS {} EFC PASSED {} DUE {}",
            self.holds, self.passed, self.due
        );
        if self.gone > 0 {
            let _ = write!(text, " FLIGHT GONE {}", self.gone);
        }
        Some(text)
    }
}

pub(crate) fn ident_text(ident: &[u8; 8]) -> String {
    let end = ident.iter().position(|b| *b == 0).unwrap_or(ident.len());
    clean(
        String::from_utf8_lossy(ident.get(..end).unwrap_or(&[])).trim_end(),
        8,
    )
}

fn state_text(state: DueState) -> String {
    match state {
        DueState::NoEfc => "NO EFC".into(),
        DueState::Ahead { .. } => "EFC AHEAD".into(),
        DueState::Due { ns } => format!("DUE {}M", ns / MINUTE_NS),
        DueState::Passed { ns } => format!("EFC PASSED {}M", ns / MINUTE_NS),
    }
}

impl HoldList {
    /// The notice for the strip: how many EFCs have passed and how many flights have gone, only
    /// the parts that apply, or `None` when neither does. Due holds are not in it.
    pub fn notice(&self) -> Option<String> {
        let passed = (self.passed > 0).then(|| format!("EFC PASSED {}", self.passed));
        let gone = (self.gone > 0).then(|| format!("HOLD FLIGHT GONE {}", self.gone));
        match (passed, gone) {
            (None, None) => None,
            (Some(p), None) => Some(p),
            (None, Some(g)) => Some(g),
            (Some(p), Some(g)) => Some(format!("{p} {g}")),
        }
    }
}

/// The refusal reason as the strip notice carries it, at most 60 characters. A reason that ends in
/// the technician's next action is cut in its words, never in that ending.
fn notice_reason(reason: &str) -> String {
    const NEXT: &str = "; REPORT TO TECHNICIAN";
    match reason.strip_suffix(NEXT) {
        Some(words) => format!("{}{NEXT}", clean(words, 60 - NEXT.len())),
        None => clean(reason, 60),
    }
}

impl HoldSession {
    /// The strip notice at the cutoff clock `now_ns`: none while there are no holds or nothing
    /// has passed or gone and [`HoldWatch::notice`] has nothing; the words `HOLD LIST NOT SHOWN` and
    /// the reason when the library refuses the list. One copy of the table and one sort of at most
    /// 1,024 holds, once per cutoff, and nothing at all while the table is empty.
    pub fn cutoff_notice(&self, now_ns: i64, lookup: FlightLookup<'_>) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        match self.list(now_ns, lookup) {
            Ok(list) => {
                let name = |handle| {
                    let flight = self.state.by_handle(handle);
                    flight.map_or_else(|| "?".to_owned(), |h| ident_text(&h.ident))
                };
                let hold = |handle| self.state.table.get(handle);
                let watch = self.watch.notice(now_ns, name, hold);
                let parts: Vec<String> = list.notice().into_iter().chain(watch).collect();
                (!parts.is_empty()).then(|| parts.join(" "))
            }
            Err(reason) => Some(format!("HOLD LIST NOT SHOWN: {}", notice_reason(&reason))),
        }
    }

    /// The holds, each as its flight's GUFI, its number and its fix, in the order of the GUFI.
    pub(crate) fn flights(&self) -> Vec<(u128, u64, FixId)> {
        let flights = self.held();
        let mut out: Vec<_> = flights
            .map(|(h, hold)| (h.key.gufi, h.handle, hold.record.fix))
            .collect();
        out.sort_unstable();
        out
    }

    /// Takes the times to the fixes of a cutoff ([`HoldWatch::cutoff`]).
    pub(crate) fn watch(&mut self, now_ns: i64, times: &[(u64, FixTime)]) {
        let holds: Vec<_> = self.held().map(|(h, hold)| (h.handle, hold)).collect();
        self.watch.cutoff(now_ns, &holds, times);
    }

    /// Whether the strip has told of an item not entered as an aircraft neared its fix.
    pub(crate) const fn has_told(&self) -> bool {
        self.watch.has_told()
    }

    fn held(&self) -> impl Iterator<Item = (&Handle, oa_hold::Hold)> {
        let holds = self.state.live().iter();
        holds.filter_map(|h| Some((h, self.state.table.get(h.handle)?)))
    }

    /// The due list at `now_ns`, once. The library refuses a clock before a hold's last change;
    /// that refusal comes back as its words. A hold whose flight is not in the flight table is
    /// listed and marked.
    pub fn list(&self, now_ns: i64, lookup: FlightLookup<'_>) -> Result<HoldList, String> {
        let mut table = self.state.table.clone();
        let mut due = vec![Due::BLANK; table.len()];
        let n = table
            .due_list(now_ns, &mut due)
            .map_err(|r| refusal_text(r).to_owned())?;
        let mut out = HoldList {
            holds: u32::try_from(n).unwrap_or(u32::MAX),
            passed: 0,
            due: 0,
            gone: 0,
            lines: Vec::with_capacity(n),
            times: Vec::with_capacity(n),
        };
        for item in due.iter().take(n) {
            let handle = self.state.by_handle(item.flight);
            let (ident, gone) = match handle {
                Some(h) => (ident_text(&h.ident), lookup(&h.key).is_none()),
                None => ("?".to_owned(), true),
            };
            match item.state {
                DueState::Passed { .. } => out.passed = out.passed.saturating_add(1),
                DueState::Due { .. } => out.due = out.due.saturating_add(1),
                DueState::NoEfc | DueState::Ahead { .. } => {}
            }
            out.gone = out.gone.saturating_add(u32::from(gone));
            let mut line = format!(
                "{ident} {} {} EFC {} {}",
                fix_text(&item.fix),
                altitude_text(item.altitude_ft),
                efc_text(item.efc),
                state_text(item.state)
            );
            // A flight that has gone has no time to its fix.
            let time = if gone {
                line.push_str(" FLIGHT GONE");
                String::new()
            } else {
                self.watch.line(item.flight, now_ns)
            };
            out.lines.push(line);
            out.times.push(time);
        }
        Ok(out)
    }

    /// The holds at `fix`, lowest altitude first.
    pub fn stack(&self, fix: &FixId, lookup: FlightLookup<'_>) -> Result<Vec<String>, String> {
        let mut table = self.state.table.clone();
        let mut rows = vec![StackEntry::BLANK; table.len()];
        let n = table
            .stack(fix, &mut rows)
            .map_err(|r| refusal_text(r).to_owned())?;
        let mut lines = Vec::with_capacity(n);
        for item in rows.iter().take(n) {
            let handle = self.state.by_handle(item.flight);
            let (ident, gone) = match handle {
                Some(h) => (ident_text(&h.ident), lookup(&h.key).is_none()),
                None => ("?".to_owned(), true),
            };
            let mut line = format!(
                "{ident} {} EFC {}",
                altitude_text(item.altitude_ft),
                efc_text(item.efc)
            );
            if item.flag == StackFlag::SharedAltitude {
                line.push_str(" SAME ALT");
            }
            if gone {
                line.push_str(" FLIGHT GONE");
            }
            lines.push(line);
        }
        Ok(lines)
    }
}

fn altitude_text(altitude_ft: Option<i32>) -> String {
    altitude_ft.map_or_else(|| "ALT NONE".into(), |ft| format!("ALT {ft}"))
}

#[cfg(test)]
mod seventh_tests;
