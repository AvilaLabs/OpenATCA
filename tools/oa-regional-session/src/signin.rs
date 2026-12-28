//! Sign-in per position on the operated console (shell, OA-FLT-066): a named controller takes a
//! local position, hands it over at a relief and signs out, each recorded on the entry chain
//! before it takes effect, and the controller's own scope preferences are restored on the way in
//! and saved on the way out.
//!
//! * The controllers come from the caller (`--controllers FILE`): one `controller NAME` line each.
//!   Without it every sign-in command is refused with [`NOT_CONFIGURED`], nothing is reserved,
//!   no byte is logged and the console takes `ACTOR` as it always did. No controller, name or
//!   preference has a default.
//! * A position is a local unit (1 or 2). At most one controller holds a position and a controller
//!   holds at most one. With sign-in configured, `ACTOR n` is refused until a controller is signed
//!   in at unit n, and a sign-out of the actor's unit clears the actor.
//! * A relief is one record: the outgoing controller signs out and the incoming one signs in as a
//!   single step that is wholly taken or wholly refused. It touches no sector, hold, handoff,
//!   alert control or flight, so what the position owned is the same before and after; only who
//!   holds the position changes, and the record names both.
//! * Preferences are only settings the scope already has: brightness, the viewing profile, range
//!   and centre. Safety settings are not in the file's grammar. Brightness is applied at once; a
//!   profile, range or centre that the running scope cannot change is named in the record as not
//!   applied. A controller with no saved preferences, and every position after a sign-out, has the
//!   position's own brightness (the one the run started with).
//! * The live console reads and writes the preference file; the log carries what was restored, so
//!   a replay reads no file and reaches the same state.
//! * The state, the plans and the words are in `oa-relief`, read by the web demo too; this module
//!   keeps the files and the audit record that is on the chain before a plan takes effect.

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::holds::clean;
use crate::sectors::{name_text, parse_name};
use oa_audit_core::{Action, Event};
use std::collections::BTreeMap;
use std::fmt::Write as _;

// The state of sign-in, its plans and its words are in `oa-relief` (core), read by the web demo too.
use oa_relief::signin::unit_slot;
pub use oa_relief::signin::{
    brief_none_offered, brief_page_missing, cancel_row, holder_name, parse_signin, plan,
    receipt_line, relief_offer_row, ControllerName, ControllerRegistry, Plan, Preferences,
    SignInAction, SignInCommand, SignInReceipt, SignInRefusal, SignInRequest, SignInSession,
    ViewGoal, ViewNow, AUDIT_WORD, BRIEF_NOT_BUILT, MAX_CONTROLLERS, NOT_CONFIGURED, NO_BRIEFING,
    POSITIONS, RELIEF_TIMEOUT_NS,
};
pub use oa_relief::{parse_registry, MAX_REGISTRY_BYTES};

/// The most bytes a preference file may hold.
pub const MAX_PREFERENCE_BYTES: usize = 64 * 1024;

/// The largest range a preference may hold, nautical miles.
const MAX_RANGE_NM: u16 = 1_000;

fn parse_number<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.parse::<T>()
        .map_err(|_| format!("{what} is not a whole number in range: {}", clean(text, 14)))
}

/// One setting line of a controller's block, checked against the scope's own limits.
fn set_preference(prefs: &mut Preferences, fields: &[&str]) -> Result<(), String> {
    match fields {
        ["brightness", pct] => {
            let percent = parse_number::<u8>(pct, "brightness")?;
            oa_display::core::profile::brightness_new(percent)
                .map_err(|error| format!("brightness refused: {error:?}"))?;
            set_once(&mut prefs.brightness_pct, percent, "brightness")
        }
        ["profile", pitch, distance] => {
            let (pitch, distance) = (
                parse_number::<u16>(pitch, "pixel pitch")?,
                parse_number::<u16>(distance, "viewing distance")?,
            );
            oa_display::core::profile::profile_new(pitch, distance)
                .map_err(|error| format!("profile refused: {error:?}"))?;
            set_once(&mut prefs.profile, (pitch, distance), "profile")
        }
        ["range", nm] => {
            let range = parse_number::<u16>(nm, "range")?;
            if !(1..=MAX_RANGE_NM).contains(&range) {
                return Err(format!("range must be 1 to {MAX_RANGE_NM} nautical miles"));
            }
            set_once(&mut prefs.range_nm, range, "range")
        }
        ["centre", lat, lon] => {
            let (lat, lon) = (
                parse_number::<i32>(lat, "latitude")?,
                parse_number::<i32>(lon, "longitude")?,
            );
            if !(-900_000_000..=900_000_000).contains(&lat)
                || !(-1_800_000_000..=1_800_000_000).contains(&lon)
            {
                return Err(
                    "centre is outside the globe; give a latitude and longitude on the globe"
                        .into(),
                );
            }
            set_once(&mut prefs.centre, (lat, lon), "centre")
        }
        _ => Err(format!(
            "not a setting the scope keeps (brightness, profile, range, centre): {}",
            clean(&fields.join(" "), 40)
        )),
    }
}

fn set_once<T>(slot: &mut Option<T>, value: T, what: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{what} is repeated; give each once"));
    }
    *slot = Some(value);
    Ok(())
}

/// The preferences of every controller that has any, kept in one local file.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreferenceFile {
    entries: BTreeMap<ControllerName, Preferences>,
}

impl PreferenceFile {
    pub fn get(&self, name: &ControllerName) -> Option<Preferences> {
        self.entries.get(name).copied()
    }

    pub fn set(&mut self, name: ControllerName, prefs: Preferences) {
        self.entries.insert(name, prefs);
    }

    /// The file text: one block per controller in name order, which [`parse_preferences`] reads
    /// back to the same file.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (name, prefs) in &self.entries {
            let _ = writeln!(text, "controller {}", name_text(name));
            if let Some(pct) = prefs.brightness_pct {
                let _ = writeln!(text, "brightness {pct}");
            }
            if let Some((pitch, distance)) = prefs.profile {
                let _ = writeln!(text, "profile {pitch} {distance}");
            }
            if let Some(range) = prefs.range_nm {
                let _ = writeln!(text, "range {range}");
            }
            if let Some((lat, lon)) = prefs.centre {
                let _ = writeln!(text, "centre {lat} {lon}");
            }
            text.push('\n');
        }
        text
    }
}

/// Reads a preference file: `controller NAME` opens a block, and the lines `brightness PCT`,
/// `profile PITCH_UM DISTANCE_MM`, `range NM` and `centre LAT_E7 LON_E7` set that controller's
/// settings, each at most once. Blank lines and lines starting `#` are skipped. A setting before
/// any controller, any other line (which includes every safety setting), a repeated controller or
/// setting, a controller the registry does not name, a value the scope would refuse and a file over
/// [`MAX_PREFERENCE_BYTES`] are refused with the line number.
pub fn parse_preferences(
    bytes: &[u8],
    registry: &ControllerRegistry,
) -> Result<PreferenceFile, String> {
    if bytes.len() > MAX_PREFERENCE_BYTES {
        return Err(format!(
            "preference file is {} bytes, over the {MAX_PREFERENCE_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "preference file is not text".to_owned())?;
    let mut file = PreferenceFile::default();
    let mut open: Option<(ControllerName, Preferences)> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fail = |reason: String| format!("preference file line {number}: {reason}");
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        if let ["controller", name] = fields.as_slice() {
            let id = parse_name(name).map_err(fail)?;
            if !registry.contains(&id) {
                return Err(fail(format!(
                    "controller {} is not in the registry; use a name from the registry",
                    clean(name, 8)
                )));
            }
            if let Some((closed, prefs)) = open.take() {
                file.entries.insert(closed, prefs);
            }
            if file.entries.contains_key(&id) {
                return Err(fail(format!(
                    "controller {} is repeated; name each controller once",
                    clean(name, 8)
                )));
            }
            open = Some((id, Preferences::default()));
            continue;
        }
        let Some((_, prefs)) = open.as_mut() else {
            return Err(fail(
                "a setting before any controller; put the setting after its controller line".into(),
            ));
        };
        set_preference(prefs, &fields).map_err(fail)?;
    }
    if let Some((closed, prefs)) = open.take() {
        file.entries.insert(closed, prefs);
    }
    Ok(file)
}

fn preferences_text(prefs: Option<Preferences>) -> String {
    let Some(prefs) = prefs else {
        return "none".into();
    };
    let mut text = String::new();
    if let Some(pct) = prefs.brightness_pct {
        let _ = write!(text, "brightness={pct} ");
    }
    if let Some((pitch, distance)) = prefs.profile {
        let _ = write!(text, "profile={pitch}/{distance} ");
    }
    if let Some(range) = prefs.range_nm {
        let _ = write!(text, "range={range} ");
    }
    if let Some((lat, lon)) = prefs.centre {
        let _ = write!(text, "centre={lat}/{lon} ");
    }
    if text.is_empty() {
        "none".into()
    } else {
        text.trim_end().to_owned()
    }
}

fn audit_event(
    cmd: &SignInCommand,
    time_ns: u64,
    role: oa_audit_core::Role,
    outcome: Result<&Plan, &str>,
) -> Result<Event, String> {
    let kind = match &cmd.request {
        SignInRequest::Config { .. } => "config",
        SignInRequest::SignIn { .. } => "sign-in",
        SignInRequest::SignOut => "sign-out",
        SignInRequest::ReliefOffer { .. } => "relief-offer",
        SignInRequest::ReliefAccept { .. } => "relief",
        SignInRequest::ReliefCancel => "relief-cancel",
    };
    let mut details = String::from("SIGN-IN-V1\n");
    let _ = write!(details, "unit\t{}\nevent\t{kind}\n", cmd.principal);
    match outcome {
        Ok(plan) => {
            let _ = write!(
                details,
                "result\taccepted\noutgoing\t{}\nincoming\t{}\nsaved\t{}\nnot_applied\t{}\nbrightness\t{}\n",
                holder_name(plan.outgoing),
                holder_name(plan.incoming),
                preferences_text(plan.saved),
                if plan.not_applied.is_empty() {
                    "none".to_owned()
                } else {
                    plan.not_applied.join(",")
                },
                plan.brightness_pct
                    .map_or_else(|| "none".to_owned(), |pct| pct.to_string()),
            );
            let _ = writeln!(
                details,
                "view\trange {} centre {}/{}",
                plan.view.view.range_nm, plan.view.view.lat_e7, plan.view.view.lon_e7
            );
            match &cmd.request {
                SignInRequest::SignIn { restore, .. }
                | SignInRequest::ReliefAccept { restore, .. } => {
                    let _ = writeln!(details, "restored\t{}", preferences_text(*restore));
                }
                SignInRequest::ReliefOffer { brief_sha256, .. } => {
                    let _ = writeln!(
                        details,
                        "briefing\t{}\ntimeout_ns\t{RELIEF_TIMEOUT_NS}",
                        oa_sha256::to_hex(brief_sha256)
                    );
                }
                _ => {}
            }
        }
        Err(reason) => {
            let _ = write!(
                details,
                "result\trefused\nrefusal\t{}\n",
                clean(reason, 160)
            );
        }
    }
    let target_text = format!("SIGNIN unit={} {kind}", cmd.principal);
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("sign-in audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("sign-in audit details: {error:?}"))?;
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
        .map_err(|error| format!("sign-in audit event: {error:?}"))?;
    Ok(event)
}

fn refuse(reason: impl Into<String>) -> SignInRefusal {
    SignInRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// What the runtime does once the record is on the chain: the state to keep, and the brightness
/// to give the scope.
// A7.2: cold struct, size guard waived; one per command.
pub(crate) struct Taken {
    pub receipt: SignInReceipt,
    pub brightness_pct: Option<u8>,
    pub view: ViewGoal,
}

/// Runs one sign-in, sign-out or relief. `scope` is the scope's settings now, its view now and
/// whether it can switch a viewing profile, and `clock_ns` the session clock (a command may not be dated before it). Refusals in order: principal or time not
/// positive and not a local unit, principal not allowed, a time in a sealed window (not audited:
/// there is no role to record or no chain to record on); then, each audited as refused, no
/// registry given, a time before the session clock, and the command's own (an unknown controller,
/// a position held or empty, a controller held elsewhere). The record is appended first; only when
/// it is on the chain does the state change.
pub(crate) fn run(
    session: &mut Option<Box<SignInSession>>,
    scope: (&Preferences, ViewNow, bool),
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &SignInCommand,
    lost: &mut u64,
) -> Result<Taken, SignInRefusal> {
    let mut sink = crate::entry_held::Sink::direct();
    let ran = run_with(session, scope, clock_ns, audit, cmd, &mut sink);
    *lost = lost.saturating_add(sink.lost());
    match ran {
        Ok(Pass::Done(taken)) => Ok(taken),
        Ok(Pass::Queued) => Err(refuse(crate::entry_held::DIRECT_QUEUED)),
        Err(refusal) => Err(refusal),
    }
}

/// [`run`] with the command's records going where `sink` says: on the chain now, queued with the
/// command waiting (pass 1), compared with the record admitted (pass 2), or queued with the command
/// taking effect at once (a sign-out takes authority away, whatever the disk does).
pub(crate) fn run_with(
    session: &mut Option<Box<SignInSession>>,
    scope: (&Preferences, ViewNow, bool),
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &SignInCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<Taken>, SignInRefusal> {
    if cmd.principal == 0 || cmd.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    if matches!(cmd.request, SignInRequest::Config { .. }) {
        return Err(refuse(
            "a registry digest is not a sign-in; REPORT TO TECHNICIAN",
        ));
    }
    let positions = session
        .as_deref()
        .map_or(POSITIONS, SignInSession::positions);
    unit_slot(cmd.principal, positions).map_err(refuse)?;
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .map_err(|error| {
                refuse(format!(
                    "sign-in principal refused: {error:?}; REPORT TO TECHNICIAN"
                ))
            })?;
    let time_ns = u64::try_from(cmd.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(cmd.time_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let outcome = match session.as_deref() {
        None => Err(NOT_CONFIGURED.to_owned()),
        Some(_) if !sink.skips_clock() && clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        Some(live) => plan(live, scope.0, scope.1, scope.2, cmd),
    };
    let event = audit_event(cmd, time_ns, role, outcome.as_ref().map_err(String::as_str))
        .map_err(refuse)?;
    let landing = match &outcome {
        Ok(_) => sink.land(audit, event, |reason| {
            audit_event(cmd, time_ns, role, Err(reason)).ok()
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
        Landing::Refused { reason, audited } => return Err(SignInRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(_) => refuse(format!(
                    "sign-in audit append: {error:?}; REPORT TO TECHNICIAN"
                )),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    match outcome {
        Ok(plan) => {
            if let Some(live) = session.as_deref_mut() {
                live.take(&plan);
            }
            Ok(Pass::Done(Taken {
                brightness_pct: plan.brightness_pct,
                view: plan.view,
                receipt: plan.receipt(audit_sequence),
            }))
        }
        Err(reason) => Err(SignInRefusal {
            reason,
            audited: true,
        }),
    }
}

/// The refusal record of a held command that is refused before or after it took effect, from the
/// command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    cmd: &SignInCommand,
    reason: &str,
) -> Option<Event> {
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .ok()?;
    let time_ns = u64::try_from(cmd.time_ns).ok()?;
    audit_event(cmd, time_ns, role, Err(reason)).ok()
}

/// The console's word for a command, which its row begins with.
pub fn kind_word(request: &SignInRequest) -> &'static str {
    match request {
        SignInRequest::Config { .. } => "CONFIG",
        SignInRequest::SignIn { .. } => "SIGNIN",
        SignInRequest::SignOut => "SIGNOUT",
        SignInRequest::ReliefOffer { .. } => "RELIEF",
        SignInRequest::ReliefAccept { .. } => "ACCEPT RELIEF",
        SignInRequest::ReliefCancel => "CANCEL RELIEF",
    }
}

/// What a command that waited for its record says when it took effect: the words after its label
/// (`kind UNIT n`), as the row of the same command taken at its step reads.
pub fn done_text(cmd: &SignInCommand, receipt: &SignInReceipt) -> String {
    let kind = kind_word(&cmd.request);
    let unit = u32::try_from(cmd.principal).unwrap_or(0);
    let line = match &cmd.request {
        SignInRequest::ReliefCancel => cancel_row(unit, receipt, AUDIT_WORD),
        _ => receipt_line(unit, kind, receipt),
    };
    let label = format!("{kind} UNIT {unit} ");
    line.strip_prefix(&label).unwrap_or(&line).to_owned()
}

/// The view the test hooks plan against.
#[cfg(test)]
const TEST_VIEW: ViewNow = ViewNow {
    lat_e7: 0,
    lon_e7: 0,
    range_nm: 0.0,
};

/// Test hook: the plan for `cmd`, without the audit.
#[cfg(test)]
pub(crate) fn plan_for_test(
    session: &SignInSession,
    current: &Preferences,
    cmd: &SignInCommand,
) -> Result<(), String> {
    plan(session, current, TEST_VIEW, false, cmd).map(|_| ())
}

/// Test hook: plans `cmd` and applies it to the session, without the audit.
#[cfg(test)]
pub(crate) fn apply_for_test(
    session: &mut SignInSession,
    current: &Preferences,
    cmd: &SignInCommand,
) -> Result<(), String> {
    let plan = plan(session, current, TEST_VIEW, false, cmd)?;
    session.take(&plan);
    Ok(())
}
