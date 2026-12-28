//! Range, centre and viewing profile changed while the operated console runs (shell, OA-DSP-133):
//! `RANGE`, `CENTRE` and `PROFILE`, each taken by the position the console acts for, recorded on
//! the entry chain before the scope changes, and logged so a replay reaches the same view.
//!
//! * Only a typed command changes the view. Wheel and trackpad motion are ignored by the console,
//!   so no view moves with no command typed.
//! * Range is whole nautical miles from [`MIN_RANGE_NM`] to [`MAX_RANGE_NM`], or one step in or out
//!   of [`RANGE_STEPS`]. No public STARS or ERAM range table is held in this repository, so the
//!   limits and the steps are this console's own and are stated, not sourced.
//! * The centre is a latitude and longitude, a fix, navaid or airport the adaptation names, or an
//!   offset in nautical miles north and east of the centre now. A name the adaptation lacks, or
//!   gives two places, is refused and the view stays.
//! * The viewing profile is the display's: refused while any text row of the scope does not follow
//!   it, naming the rows (the same refusal a run's start gives).
//! * Every command, accepted or refused, is one `VIEW-V1` record on the entry chain, appended
//!   before the scope changes; a command whose record cannot be appended changes nothing. The log
//!   carries the command as typed (a name or an offset is resolved again on replay, against the
//!   same adaptation and the same view, with the same result).
//! * The next frame is drawn whole at the new view. The lists (alerts, coast, status) keep their
//!   screen places, and an alert stays in them whether or not its aircraft is still on the map.

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::holds::clean;
use crate::sectors::{name_text, parse_name};
use oa_audit_core::{Action, Event};
use std::fmt::Write as _;

/// The least range a command may ask for, nautical miles from the centre to the nearest edge.
pub const MIN_RANGE_NM: i32 = 1;

/// The greatest range a command may ask for.
pub const MAX_RANGE_NM: i32 = 1000;

/// The ranges `RANGE IN` and `RANGE OUT` step through.
pub const RANGE_STEPS: [i32; 18] = [
    1, 2, 5, 10, 20, 30, 40, 60, 80, 100, 150, 200, 250, 300, 400, 500, 750, 1000,
];

/// The most an offset may be, hundredths of a nautical mile.
pub const MAX_OFFSET_CNM: i32 = 200_000;

/// What a command asks for.
// A7.2: cold enum, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewRequest {
    /// A range in whole nautical miles.
    Range { nm: i32 },
    /// One step through [`RANGE_STEPS`]: smaller when `inward`.
    RangeStep { inward: bool },
    /// A centre, latitude and longitude in 1e-7 degrees.
    Centre { lat_e7: i32, lon_e7: i32 },
    /// The place the adaptation names this.
    CentreFix { ident: [u8; 8] },
    /// An offset from the centre now, hundredths of a nautical mile.
    CentreBy { north_cnm: i32, east_cnm: i32 },
    /// A viewing profile.
    Profile { pitch_um: u16, distance_mm: u16 },
}

/// A command with who gave it and when.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewCommand {
    /// The position the console acts for (unit 1 or 2).
    pub principal: u64,
    pub time_ns: i64,
    pub request: ViewRequest,
}

/// What a command comes to once its names and steps are looked up: the view to give the scope.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolved {
    pub range_nm: Option<f64>,
    pub centre: Option<(i32, i32)>,
    pub profile: Option<(u16, u16)>,
}

/// A command taken, and the audit record that holds it.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewReceipt {
    pub audit_sequence: u64,
    pub resolved: Resolved,
}

/// A command refused and why.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewRefusal {
    pub reason: String,
    /// Whether the refusal is on the entry chain.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> ViewRefusal {
    ViewRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// The rule for a profile pitch, whether read from typed text or carried in a request.
pub fn check_pitch(pitch_um: i64) -> Result<u16, String> {
    u16::try_from(pitch_um).map_err(|_| "pitch is outside 1 to 65535 um".to_owned())
}

/// The rule for a profile distance, whether read from typed text or carried in a request.
pub fn check_distance(distance_mm: i64) -> Result<u16, String> {
    u16::try_from(distance_mm).map_err(|_| "distance is outside 1 to 65535 mm".to_owned())
}

/// The next range in [`RANGE_STEPS`] in or out of `range_nm`, or why there is none.
pub fn step_range(range_nm: f64, inward: bool) -> Result<i32, String> {
    let next = if inward {
        RANGE_STEPS.iter().rev().find(|s| f64::from(**s) < range_nm)
    } else {
        RANGE_STEPS.iter().find(|s| f64::from(**s) > range_nm)
    };
    next.copied().ok_or_else(|| {
        format!(
            "the range is already the {} of {MIN_RANGE_NM} to {MAX_RANGE_NM} NM",
            if inward { "least" } else { "greatest" }
        )
    })
}

/// Checks a whole-mile range against the console's limits.
pub fn check_range(nm: i32) -> Result<i32, String> {
    if (MIN_RANGE_NM..=MAX_RANGE_NM).contains(&nm) {
        Ok(nm)
    } else {
        Err(format!(
            "range {nm} NM is outside {MIN_RANGE_NM} to {MAX_RANGE_NM} NM"
        ))
    }
}

/// Checks an offset against [`MAX_OFFSET_CNM`].
pub fn check_offset(north_cnm: i32, east_cnm: i32) -> Result<(), String> {
    if north_cnm.unsigned_abs() > MAX_OFFSET_CNM.unsigned_abs()
        || east_cnm.unsigned_abs() > MAX_OFFSET_CNM.unsigned_abs()
    {
        return Err(format!(
            "an offset may be at most {} NM each way",
            MAX_OFFSET_CNM / 100
        ));
    }
    Ok(())
}

/// A coordinate in 1e-7 degrees as text, sign and seven places.
pub fn e7_text(value: i32) -> String {
    let magnitude = i64::from(value).abs();
    format!(
        "{}{}.{:07}",
        if value < 0 { "-" } else { "" },
        magnitude / 10_000_000,
        magnitude % 10_000_000
    )
}

/// A signed decimal with at most `places` places as an integer scaled by 10^places, without
/// floating point; `None` when it is not one or does not fit.
fn parse_scaled(text: &str, places: u32) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || (digits.contains('.') && fraction.is_empty())
        || whole.len() > 6
        || fraction.len() > usize::try_from(places).ok()?
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let scale = 10_i64.checked_pow(places)?;
    let mut value = whole.parse::<i64>().ok()?.checked_mul(scale)?;
    if !fraction.is_empty() {
        let padded = format!("{fraction:0<width$}", width = usize::try_from(places).ok()?);
        value = value.checked_add(padded.parse::<i64>().ok()?)?;
    }
    Some(if negative { -value } else { value })
}

/// What the console says of a taken command.
pub fn receipt_line(unit: u32, kind: &str, receipt: &ViewReceipt) -> String {
    format!("{kind} UNIT {unit}{}", receipt_tail(receipt))
}

/// The words of [`receipt_line`] after the label: what the view became, and the audit number.
fn receipt_tail(receipt: &ViewReceipt) -> String {
    let mut line = String::new();
    if let Some(nm) = receipt.resolved.range_nm {
        let _ = write!(line, " {nm} NM");
    }
    if let Some((lat, lon)) = receipt.resolved.centre {
        let _ = write!(line, " {} {}", e7_text(lat), e7_text(lon));
    }
    if let Some((pitch, distance)) = receipt.resolved.profile {
        let _ = write!(line, " {pitch} UM {distance} MM");
    }
    let _ = write!(line, " AUDIT {}", receipt.audit_sequence);
    line
}

fn request_text(request: &ViewRequest) -> (&'static str, String) {
    match request {
        ViewRequest::Range { nm } => ("range", format!("{nm}")),
        ViewRequest::RangeStep { inward } => {
            ("range-step", if *inward { "in" } else { "out" }.to_owned())
        }
        ViewRequest::Centre { lat_e7, lon_e7 } => (
            "centre",
            format!("{} {}", e7_text(*lat_e7), e7_text(*lon_e7)),
        ),
        ViewRequest::CentreFix { ident } => ("centre-fix", name_text(ident)),
        ViewRequest::CentreBy {
            north_cnm,
            east_cnm,
        } => ("centre-by", format!("{north_cnm} {east_cnm}")),
        ViewRequest::Profile {
            pitch_um,
            distance_mm,
        } => ("profile", format!("{pitch_um} {distance_mm}")),
    }
}

fn audit_event(
    cmd: &ViewCommand,
    time_ns: u64,
    role: oa_audit_core::Role,
    outcome: Result<&Resolved, &str>,
) -> Result<Event, String> {
    let (kind, asked) = request_text(&cmd.request);
    let mut details = String::from("VIEW-V1\n");
    let _ = write!(
        details,
        "unit\t{}\nevent\t{kind}\nrequest\t{asked}\n",
        cmd.principal
    );
    match outcome {
        Ok(resolved) => {
            details.push_str("result\taccepted\n");
            if let Some(nm) = resolved.range_nm {
                let _ = writeln!(details, "range\t{nm}");
            }
            if let Some((lat, lon)) = resolved.centre {
                let _ = writeln!(details, "centre\t{} {}", e7_text(lat), e7_text(lon));
            }
            if let Some((pitch, distance)) = resolved.profile {
                let _ = writeln!(details, "profile\t{pitch} {distance}");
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
    let target_text = format!("VIEW unit={} {kind}", cmd.principal);
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("view audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("view audit details: {error:?}"))?;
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
        .map_err(|error| format!("view audit event: {error:?}"))?;
    Ok(event)
}

/// Takes one command on the entry chain. `outcome` is what the command comes to, or the reason it
/// cannot (an unknown fix, a range outside the limits, a view the display refuses), worked out by
/// the caller on the scope as it is; `clock_ns` is the session clock. Refusals in order: the
/// principal or time not positive, not a local unit, not allowed, or in a sealed window (none
/// audited: there is no role to record); then, each audited as refused, a time before the session
/// clock and `outcome`'s own. The record is appended first; only when it is on the chain is the
/// resolved view is returned, in its receipt, for the caller to apply.
pub(crate) fn run(
    outcome: Result<Resolved, String>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &ViewCommand,
    lost: &mut u64,
) -> Result<ViewReceipt, ViewRefusal> {
    let mut sink = crate::entry_held::Sink::direct();
    let ran = run_with(outcome, clock_ns, audit, cmd, &mut sink);
    *lost = lost.saturating_add(sink.lost());
    match ran {
        Ok(Pass::Done(receipt)) => Ok(receipt),
        Ok(Pass::Queued) => Err(refuse(crate::entry_held::DIRECT_QUEUED)),
        Err(refusal) => Err(refusal),
    }
}

/// [`run`] with the command's records going where `sink` says: on the chain now, queued with the
/// command waiting (pass 1), or compared with the record admitted (pass 2).
pub(crate) fn run_with(
    outcome: Result<Resolved, String>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &ViewCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<ViewReceipt>, ViewRefusal> {
    if cmd.principal == 0 || cmd.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    if audit.registry.lookup(cmd.principal).is_none() {
        return Err(refuse("the position must be a unit of this session"));
    }
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .map_err(|error| {
                refuse(format!(
                    "view principal refused: {error:?}; REPORT TO TECHNICIAN"
                ))
            })?;
    let time_ns = u64::try_from(cmd.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(cmd.time_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let outcome = match outcome {
        Ok(_) if !sink.skips_clock() && clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        other => other,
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
        // Only a refusal is queued here: a view change waits for its record.
        Landing::Queued => AUDIT_QUEUED,
        Landing::Lost => AUDIT_NOT_RECORDED,
        Landing::Refused { reason, audited } => return Err(ViewRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(_) => refuse(format!(
                    "view audit append: {error:?}; REPORT TO TECHNICIAN"
                )),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    match outcome {
        Ok(resolved) => Ok(Pass::Done(ViewReceipt {
            audit_sequence,
            resolved,
        })),
        Err(reason) => Err(ViewRefusal {
            reason,
            audited: true,
        }),
    }
}

/// The refusal record of a held command that is refused before or after it took effect, from the
/// command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    cmd: &ViewCommand,
    reason: &str,
) -> Option<Event> {
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .ok()?;
    let time_ns = u64::try_from(cmd.time_ns).ok()?;
    audit_event(cmd, time_ns, role, Err(reason)).ok()
}

/// What a command that waited for its record says when it took effect: the words after its label
/// (`kind UNIT n`), as the row of the same command taken at its step reads.
pub fn done_text(receipt: &ViewReceipt) -> String {
    receipt_tail(receipt).trim_start().to_owned()
}

/// A console view action.
// A7.2: cold enum, size guard waived; one per console row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewAction {
    pub request: ViewRequest,
    /// The word the console row starts with.
    pub kind: &'static str,
}

/// Reads `RANGE nm`, `RANGE IN`, `RANGE OUT`, `CENTRE lat lon`, `CENTRE FIX NAME`,
/// `CENTRE BY north east` and `PROFILE pitch_um distance_mm`; `None` when the words are none of
/// these verbs. A value outside what the scope takes is not a parse error: it is refused, and
/// audited, when the command is taken.
pub fn parse_view(fields: &[&str]) -> Option<Result<ViewAction, String>> {
    let verb = *fields.first()?;
    let kind: &'static str = match verb {
        "RANGE" => "RANGE",
        "CENTRE" => "CENTRE",
        "PROFILE" => "PROFILE",
        _ => return None,
    };
    let number = |text: &str, what: &str| -> Result<i32, String> {
        text.parse::<i32>()
            .map_err(|_| format!("{what} is not a whole number: {}", clean(text, 14)))
    };
    let coordinate = |text: &str, what: &str| -> Result<i32, String> {
        parse_scaled(text, 7)
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| format!("{what} is not a decimal degree: {}", clean(text, 14)))
    };
    let offset = |text: &str, what: &str| -> Result<i32, String> {
        parse_scaled(text, 2)
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| {
                format!(
                    "{what} is not nautical miles to two places: {}",
                    clean(text, 14)
                )
            })
    };
    let request = match fields {
        ["RANGE", "IN"] => Ok(ViewRequest::RangeStep { inward: true }),
        ["RANGE", "OUT"] => Ok(ViewRequest::RangeStep { inward: false }),
        ["RANGE", nm] => number(nm, "range").map(|nm| ViewRequest::Range { nm }),
        ["CENTRE", "FIX", name] => parse_name(name)
            .map(|ident| ViewRequest::CentreFix { ident })
            .map_err(|_| "CENTRE FIX takes a name of one to eight capital letters or digits".into()),
        ["CENTRE", "BY", north, east] => offset(north, "north").and_then(|north_cnm| {
            offset(east, "east").map(|east_cnm| ViewRequest::CentreBy {
                north_cnm,
                east_cnm,
            })
        }),
        ["CENTRE", lat, lon] => coordinate(lat, "latitude").and_then(|lat_e7| {
            coordinate(lon, "longitude").map(|lon_e7| ViewRequest::Centre { lat_e7, lon_e7 })
        }),
        ["PROFILE", pitch, distance] => number(pitch, "pitch")
            .and_then(|p| check_pitch(i64::from(p)))
            .and_then(|pitch_um| {
                number(distance, "distance")
                    .and_then(|d| check_distance(i64::from(d)))
                    .map(|distance_mm| ViewRequest::Profile {
                        pitch_um,
                        distance_mm,
                    })
            }),
        _ => Err("RANGE nm|IN|OUT, CENTRE lat lon|FIX name|BY north east or PROFILE pitch_um distance_mm"
            .to_owned()),
    };
    Some(request.map(|request| ViewAction { request, kind }))
}
