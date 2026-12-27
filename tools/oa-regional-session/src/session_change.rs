//! What the session itself does, on the entry chain (OA-AUDIT-019): its start, with what it was
//! started on; its end, with why; its terminal left and taken back; the position its entries are
//! made from; and of the entries, those that never came to a record of their own (OA-AUDIT-020).
//!
//! Each is an input of the log (record kind [`KIND`]) that holds the text of its record, so a replay
//! writes the same chain, byte for byte. It changes nothing else: no flight, no alert, no picture, but
//! for the line of the strip that an acknowledgement takes away.
//! The terminal's state is no input of the engine, and its record is logged all the same, since a
//! record the replay did not make would leave every record behind it with another hash.
//!
//! A crash writes no end. A chain with a start and no end behind it is of a session that stopped, or
//! that still runs, and `oa-audit-verify` says so.

use crate::entry_audit::{clean, hex, Stamp};
use crate::entry_held::Append;
use crate::input_log::{apply_with, Applied, Evidence, InputSide, LogInput, Outcome};
use crate::input_log_audit::AuditInput;
use crate::input_log_codec::{decode_stamp, encode_stamp, CodecError, Dec, Enc};
use crate::input_log_file::FileLog;
use crate::input_log_more::{get_string, put_text};
use crate::runtime::{regional_append_unwaited, regional_signin_config_sha256, RegionalRuntime};
use oa_audit_core::{os_user, Action, Event, Role, CONSOLE_PRINCIPAL};
use oa_audit_log::offline::OsUser;
use std::fmt::Write as _;

/// The record kind of [`AuditInput::Session`].
pub(crate) const KIND: u8 = 59;

/// The longest reason a record gives for the end.
const REASON_MAX: usize = 400;
/// The longest text of one setting in the record of the start.
const SETTING_MAX: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Start,
    End,
    TerminalAway,
    TerminalBack,
    PositionSelected,
    EntryRefused,
    TakeDropped,
    PilotTold,
    LossAcknowledged,
    /// The session was taken on by an order past the rule of two machines (OA-REG-144).
    OrderPastRule,
}

impl Change {
    const ALL: [(u8, Change, &'static str); 10] = [
        (1, Change::Start, oa_audit_core::SESSION_START),
        (2, Change::End, oa_audit_core::SESSION_END),
        (3, Change::TerminalAway, oa_audit_core::TERMINAL_AWAY),
        (4, Change::TerminalBack, oa_audit_core::TERMINAL_BACK),
        (
            5,
            Change::PositionSelected,
            oa_audit_core::POSITION_SELECTED,
        ),
        (6, Change::EntryRefused, oa_audit_core::ENTRY_REFUSED),
        (7, Change::TakeDropped, oa_audit_core::TAKE_DROPPED),
        (8, Change::PilotTold, oa_audit_core::PILOT_TOLD),
        (
            9,
            Change::LossAcknowledged,
            oa_audit_core::LOSS_ACKNOWLEDGED,
        ),
        (10, Change::OrderPastRule, oa_audit_core::ORDER_PAST_RULE),
    ];

    fn row(self) -> (u8, &'static str) {
        let row = Self::ALL.iter().find(|(_, change, _)| *change == self);
        row.map_or((0, ""), |(code, _, target)| (*code, target))
    }
}

/// One record of what the session did.
// A7.2: cold struct, size guard waived; a few per session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionChange {
    pub change: Change,
    /// Whom the record names: the position set at the console, the console itself, or, for a start,
    /// the operating system's user.
    pub principal: u64,
    /// The session's time.
    pub time_ns: u64,
    /// The clock readings when it was made, which end the details of the record.
    pub stamp: Stamp,
    /// The details of the record ahead of the clock readings.
    pub details: String,
}

impl SessionChange {
    /// A record of the session at `at_ns`, made at `stamp` with `actor` set at the console. The
    /// controller it names is the one signed in at that position, who need not have made the change.
    pub(crate) fn new(
        change: Change,
        runtime: &RegionalRuntime,
        actor: Option<u32>,
        at_ns: i64,
        stamp: Stamp,
        fields: &str,
    ) -> Self {
        let position = position_text(actor);
        let holder = actor.and_then(|unit| crate::runtime::regional_signin_holder(runtime, unit));
        let signed_in = match holder {
            Some(name) => clean(String::from_utf8_lossy(&name).trim_end_matches('\0'), 8),
            None if regional_signin_config_sha256(runtime).is_none() => {
                "no sign-in in this session".to_owned()
            }
            None => "nobody".to_owned(),
        };
        Self {
            change,
            principal: actor.map_or(CONSOLE_PRINCIPAL, u64::from),
            time_ns: u64::try_from(at_ns).unwrap_or(0).max(1),
            stamp,
            details: format!(
                "SESSION-CHANGE-V1\nposition\t{position}\nsigned_in\t{signed_in}\n{fields}"
            ),
        }
    }

    /// The record of the start at `at_ns`, made at `stamp`, by the operating system's `user` whose
    /// process this is. Nobody has signed in and no position is set yet.
    pub(crate) fn start(
        runtime: &RegionalRuntime,
        user: OsUser,
        at_ns: i64,
        stamp: Stamp,
        fields: &str,
    ) -> Self {
        let fields = format!("{}{fields}", user.fields());
        let start = Self::new(Change::Start, runtime, None, at_ns, stamp, &fields);
        Self {
            principal: user.principal(),
            ..start
        }
    }

    pub(crate) fn event(&self) -> Result<Event, String> {
        let bad = |error: oa_audit_core::AuditError| format!("session record: {error:?}");
        let (target, target_len) =
            oa_audit_core::target(self.change.row().1.as_bytes()).map_err(bad)?;
        let details = format!(
            "{}wall_ms\t{:020}\n{}",
            self.details,
            self.stamp.wall_ms,
            timed_field("monotonic_ns", self.stamp.monotonic_ns)
        );
        let (details, details_len) = oa_audit_core::details(details.as_bytes()).map_err(bad)?;
        let event = Event {
            principal: self.principal,
            role: Role::Operate,
            action: Action::SessionChange,
            target,
            target_len,
            time_ns: self.time_ns,
            details,
            details_len,
        };
        oa_audit_core::validate_event(&event).map_err(bad)?;
        Ok(event)
    }
}

pub(crate) fn encode(enc: &mut Enc, input: &SessionChange) -> Result<u8, CodecError> {
    enc.u8(input.change.row().0);
    enc.u64(input.principal);
    enc.u64(input.time_ns);
    encode_stamp(enc, input.stamp);
    put_text(enc, input.details.as_bytes())?;
    Ok(KIND)
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<SessionChange, CodecError> {
    let code = dec.u8()?;
    let known = Change::ALL.iter().find(|(known, _, _)| *known == code);
    let (_, change, _) = known.ok_or(CodecError::BadValue("session change"))?;
    let principal = dec.u64()?;
    let user = os_user(principal).is_some() && *change == Change::Start;
    if !(user || matches!(principal, 1 | 2 | CONSOLE_PRINCIPAL)) {
        return Err(CodecError::BadValue("session change principal"));
    }
    Ok(SessionChange {
        change: *change,
        principal,
        time_ns: dec.u64()?,
        stamp: decode_stamp(dec)?,
        details: get_string(dec)?,
    })
}

pub(crate) fn apply(runtime: &mut RegionalRuntime, input: &SessionChange) -> Applied {
    if input.change == Change::LossAcknowledged {
        // Ahead of its own record: should that be lost too, the strip has a new one to show.
        crate::runtime::regional_acknowledge_unrecorded(runtime);
    }
    let appended = input
        .event()
        .map(|event| regional_append_unwaited(runtime, event));
    let evidence = match appended {
        Ok(Some(Append::Recorded { sequence })) => {
            Evidence::Done(format!("session record {sequence}"))
        }
        Ok(Some(Append::Queued)) => Evidence::Done("session record queued".into()),
        Ok(Some(Append::Failed(reason))) => Evidence::Refused(reason.0),
        Ok(None) => Evidence::Refused(crate::commands::NO_ENTRY_CHAIN.into()),
        Err(reason) => Evidence::Refused(reason),
    };
    Applied {
        evidence,
        frame: None,
        outcome: Outcome::None,
    }
}

/// Logs `change`, when there is a log, and puts it on the chain or in its outbox. `Err` says why it
/// is not there.
pub(crate) fn record_session_change(
    runtime: &mut RegionalRuntime,
    log: Option<&mut FileLog>,
    change: SessionChange,
) -> Result<(), String> {
    let input = LogInput::Audit(AuditInput::Session(change));
    let applied = match log {
        Some(log) => log.apply(runtime, &input),
        None => apply_with(runtime, &mut InputSide::none(), &input),
    };
    match applied.evidence {
        Evidence::Refused(reason) => Err(reason),
        _ => Ok(()),
    }
}

/// Records, on a session that has a chain, the order past the rule that `seat` says this engine is the
/// first to serve after: the engine gone past, when the order was given, and the time of the newest thing
/// the log held, `reached`. A record that cannot be made is said and tried again by the next engine.
pub(crate) fn record_order_past(
    seat: Option<&dyn crate::standby::Seat>,
    runtime: &mut RegionalRuntime,
    log: &mut FileLog,
    reached: Option<Stamp>,
) {
    let Some(seat) = seat.filter(|_| crate::runtime::regional_entry_chain(runtime).is_some())
    else {
        return;
    };
    seat.past_the_rule(&mut |past, at_s| {
        let at_ns = crate::runtime::regional_clock_ns(runtime).unwrap_or(0);
        let fields = format!(
            "past_engine\t{past}\nordered_unix_s\t{at_s}\n{}",
            reached.map_or_else(
                || "log_to_wall_ms\tnone\n".to_owned(),
                |last| format!("log_to_wall_ms\t{}\n", last.wall_ms)
            )
        );
        let stamp = crate::commands::read_stamp();
        let change = Change::OrderPastRule;
        let change = SessionChange::new(change, runtime, None, at_ns, stamp, &fields);
        let made = record_session_change(runtime, Some(log), change);
        if let Err(reason) = &made {
            eprintln!("ORDER PAST THE RULE NOT RECORDED; REPORT TO TECHNICIAN ({reason})");
        }
        made.is_ok()
    });
}

/// What a session was started on. Everything not given is stated as not given.
// A7.2: cold struct, size guard waived; one per session.
pub(crate) struct Started<'a> {
    pub program: &'static str,
    pub model: &'a crate::cli::ModelSource,
    pub input_sha256: Option<[u8; 32]>,
    pub training: bool,
    /// Whether the terrain warning runs, and on what.
    pub terrain_warning: String,
    pub weather: Option<crate::weather::WeatherSetup>,
    pub input_log: bool,
    pub idle_limit_seconds: Option<u64>,
    /// Started without sign-in by the option that says so.
    pub no_sign_in: bool,
    pub holds: Option<oa_hold::Config>,
    /// Where the host's power is read from.
    pub power_status: &'static str,
    /// The digests of the files it was given and the values of its other settings, by name.
    pub given: Vec<(&'static str, String)>,
}

/// The position set at the console, as a record says it.
pub(crate) fn position_text(actor: Option<u32>) -> String {
    actor.map_or_else(|| "none set".to_owned(), |unit| format!("unit {unit}"))
}

/// A file a session was given, by its digest, or that it was given none.
pub(crate) fn digest(sha: Option<[u8; 32]>) -> String {
    sha.map_or_else(|| "none".to_owned(), |sha| hex(&sha))
}

/// A setting a session was given, by its values, or that it was given none.
fn setting<T: std::fmt::Debug>(value: Option<T>) -> String {
    value.map_or_else(
        || "none".to_owned(),
        |value| clean(&format!("{value:?}"), SETTING_MAX),
    )
}

impl Started<'_> {
    pub(crate) fn fields(&self, runtime: &RegionalRuntime) -> String {
        use crate::cli::ModelSource;
        let model = match self.model {
            ModelSource::IssuedPackage {
                expected_manifest_sha256,
                processor_id,
                ..
            } => format!(
                "ISSUED PACKAGE manifest {} processor {processor_id}",
                hex(expected_manifest_sha256)
            ),
            ModelSource::Snapshot(_) => "BARE SNAPSHOT, no issue record".to_owned(),
            ModelSource::Synthetic => "SYNTHETIC MODEL, no issue record".to_owned(),
        };
        let given = |given: bool| if given { "on" } else { "off" };
        let mut out = format!(
            "program\t{}\nmodel\t{model}\nadaptation_sha256\t{}\ninput_sha256\t{}\ntraining\t{}\nterrain_warning\t{}\n",
            self.program,
            hex(&crate::runtime::regional_adaptation_sha256(runtime)),
            digest(self.input_sha256),
            given(self.training),
            self.terrain_warning,
        );
        let idle = self
            .idle_limit_seconds
            .map_or_else(|| "none".to_owned(), |limit| format!("{limit} s"));
        let _ = write!(
            out,
            "weather\t{}\ninput_log\t{}\nidle_limit\t{idle}\nhold_limits\t{}\npower_status\t{}\n",
            setting(self.weather),
            given(self.input_log),
            setting(self.holds),
            self.power_status,
        );
        let controllers = match regional_signin_config_sha256(runtime) {
            Some(sha) => format!("{} an entry needs a controller signed in", hex(&sha)),
            None if self.no_sign_in => "none, no sign-in, by --no-sign-in".to_owned(),
            None => "none, no sign-in".to_owned(),
        };
        let _ = writeln!(out, "controllers\t{controllers}");
        for (name, value) in &self.given {
            let _ = writeln!(out, "{name}\t{value}");
        }
        out
    }
}

/// A field whose value depends on when things happened, in the 20 digits any `u64` fits in: the size
/// of a record is of what the session was given and not of how fast it ran.
pub(crate) fn timed_field(name: &str, value: u64) -> String {
    format!("{name}\t{value:020}\n")
}

/// The field of the end that says why.
pub(crate) fn reason_field(reason: &str) -> String {
    format!("reason\t{}\n", clean(reason, REASON_MAX))
}

/// What a run of `oa-regional-session` was given.
// A7.2: cold struct, size guard waived; one per run.
pub(crate) struct RunGiven<'a> {
    pub input: &'a crate::cli::SessionInput<'a>,
    pub model: &'a crate::cli::ModelSource,
    pub terrain: &'a crate::cli::MsawSource,
    pub terrain_sha256: Option<[u8; 32]>,
    pub performance_sha256: Option<[u8; 32]>,
    pub options: &'a crate::cli::RegionalSessionOptions,
    /// The first receipt of the input.
    pub first_ns: i64,
}

/// The records that open a run: the entry record rule in its log, and its start on the entry chain,
/// when it was given one. A run whose start cannot be recorded does not start.
pub(crate) fn start_run(
    runtime: &mut RegionalRuntime,
    mut log: Option<&mut FileLog>,
    given: &RunGiven<'_>,
) -> Result<(), String> {
    use crate::cli::MsawSource;
    if let Some(log) = log.as_deref_mut() {
        crate::input_log_audit::start(log, runtime)?;
    }
    if given.input.entry_audit.is_none() {
        return Ok(());
    }
    let options = given.options;
    let radar = given.input.radar;
    let fusion = radar.and_then(|side| side.fusion().map(|fusion| (side, fusion)));
    let mut started = Started {
        program: "run",
        model: given.model,
        input_sha256: Some(oa_sha256::sha256(given.input.bytes)),
        training: false,
        terrain_warning: match given.terrain {
            MsawSource::Disabled => "off".to_owned(),
            MsawSource::Synthetic => "on, SYNTHETIC DATA".to_owned(),
            MsawSource::Manifest(_) => format!(
                "on, supplied data {}",
                given
                    .terrain_sha256
                    .map_or_else(|| "of no known digest".to_owned(), |sha| hex(&sha))
            ),
        },
        weather: given.input.weather.map(|(_, setup)| setup),
        input_log: log.is_some(),
        idle_limit_seconds: None,
        no_sign_in: false,
        holds: None,
        power_status: "not read",
        given: vec![
            (
                "package_approval",
                crate::runtime::package_approval::regional_approval_text(runtime),
            ),
            (
                "crda_config",
                digest(options.crda.as_ref().map(|c| c.sha256())),
            ),
            (
                "mci_config",
                digest(options.mci.as_ref().map(|c| c.sha256())),
            ),
            (
                "code_bank",
                digest(options.code_bank.as_ref().map(|c| c.sha256())),
            ),
            (
                "special_use_areas",
                digest(options.sua.as_ref().map(|c| c.sha256())),
            ),
            (
                "wake_config",
                digest(options.wake.as_ref().map(|c| c.sha256())),
            ),
            ("performance", digest(given.performance_sha256)),
            (
                "radar_sites",
                digest(fusion.map(|(side, _)| side.sites_sha256())),
            ),
            (
                "radar_registration",
                setting(fusion.map(|(_, fusion)| fusion.registration)),
            ),
            ("position_profile", setting(options.display.position)),
            ("separation", setting(options.separation)),
            ("route_conformance", setting(options.route_conform)),
        ],
    };
    if fusion.is_some_and(|(_, fusion)| fusion.primary_paths) {
        started.given.push(("primary_paths", setting(Some(true))));
    }
    let fields = started.fields(runtime);
    let user = OsUser::of_this_process();
    let stamp = crate::commands::read_stamp();
    let change = SessionChange::start(runtime, user, given.first_ns, stamp, &fields);
    record_session_change(runtime, log, change)
        .map_err(|reason| format!("{START_NOT_RECORDED}: {reason}"))
}

/// Why a session with a chain does not start.
pub(crate) const START_NOT_RECORDED: &str =
    "the start of the session could not be recorded on its entry chain; REPORT TO TECHNICIAN";

/// Records the end of a run on its entry chain, with the error that ended it if one did. A record
/// the chain does not take is counted with the others the run says it lost.
pub(crate) fn end_run(
    runtime: &mut RegionalRuntime,
    log: Option<&mut FileLog>,
    first_ns: i64,
    error: Option<&String>,
) {
    if crate::runtime::regional_entry_chain(runtime).is_none() {
        return;
    }
    let at_ns = crate::runtime::regional_clock_ns(runtime).unwrap_or(first_ns);
    let reason = error.map_or("the end of the input", String::as_str);
    let stamp = crate::commands::read_stamp();
    let fields = reason_field(reason);
    let change = SessionChange::new(Change::End, runtime, None, at_ns, stamp, &fields);
    if let Err(reason) = record_session_change(runtime, log, change) {
        eprintln!("{END_NOT_RECORDED} ({reason})");
    }
}

/// How the text starts that says a session's end is not on its chain.
pub(crate) const END_NOT_RECORDED: &str = "SESSION END NOT RECORDED; REPORT TO TECHNICIAN";

/// Says on the terminal how many records the entry chain of a run did not take.
pub(crate) fn say_lost(runtime: &RegionalRuntime) {
    let Some((path, _)) = crate::runtime::regional_entry_chain(runtime) else {
        return;
    };
    let (_, lost) = crate::entry_audit::chain_gap(&path);
    if lost > 0 {
        eprintln!("entry audit chain: {lost} record(s) could not be written; REPORT TO TECHNICIAN");
    }
}

#[cfg(test)]
#[path = "session_change_tests.rs"]
mod tests;
