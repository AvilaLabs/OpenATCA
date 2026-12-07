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

use crate::alert_control::AlertControlAudit;
use crate::holds::clean;
use crate::sectors::{name_text, parse_name};
use oa_audit_core::{Action, Event};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The reason every command gets when the run gave no controller registry.
pub const NOT_CONFIGURED: &str = "sign-in not configured; start with a controller registry";

/// The most bytes a controller registry may hold.
pub const MAX_REGISTRY_BYTES: usize = 16 * 1024;

/// How long an offered relief stays open, ns, counted on the session clock from the offer. OUR
/// CHOICE: 5 minutes; no order gives one. A command dated later finds the offer timed out.
pub const RELIEF_TIMEOUT_NS: i64 = 300_000_000_000;

/// The digest an offer carries when the console could not build the briefing; no briefing has it.
/// The offer is then refused with [`BRIEF_NOT_BUILT`] (after the refusals that do not need a
/// briefing), so the refusal is an audit record and an input record like any other.
pub const NO_BRIEFING: [u8; 32] = [0; 32];

/// The reason an offer without a briefing is refused; the console row names why it was not built.
pub const BRIEF_NOT_BUILT: &str =
    "the relief briefing could not be built; correct the cause on the row and enter RELIEF again";

/// The most controllers a registry may name.
pub const MAX_CONTROLLERS: usize = 256;

/// The most bytes a preference file may hold.
pub const MAX_PREFERENCE_BYTES: usize = 64 * 1024;

/// The local positions: units 1 and 2.
pub const POSITIONS: usize = 2;

/// A controller's name: one to eight capital letters or digits, zero filled.
pub type ControllerName = [u8; 8];

/// The controllers a run knows, as the caller wrote them.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerRegistry {
    sha256: [u8; 32],
    names: Vec<ControllerName>,
}

impl ControllerRegistry {
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    pub fn names(&self) -> &[ControllerName] {
        &self.names
    }

    pub fn contains(&self, name: &ControllerName) -> bool {
        self.names.contains(name)
    }
}

/// Reads a controller registry: one `controller NAME` line each, blank lines and lines starting
/// `#` skipped. Any other line, a repeated name, a name that is not one to eight capital letters
/// or digits, a registry with no controller, more than [`MAX_CONTROLLERS`] and a file over
/// [`MAX_REGISTRY_BYTES`] are refused with the line number.
pub fn parse_registry(bytes: &[u8]) -> Result<ControllerRegistry, String> {
    if bytes.len() > MAX_REGISTRY_BYTES {
        return Err(format!(
            "controller registry is {} bytes, over the {MAX_REGISTRY_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "controller registry is not text".to_owned())?;
    let mut names: Vec<ControllerName> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fail = |reason: String| format!("controller registry line {number}: {reason}");
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        match fields.as_slice() {
            ["controller", name] => {
                let id = parse_name(name).map_err(fail)?;
                if names.contains(&id) {
                    return Err(fail(format!(
                        "controller {} is repeated; name each controller once",
                        clean(name, 8)
                    )));
                }
                if names.len() >= MAX_CONTROLLERS {
                    return Err(fail(format!(
                        "more than {MAX_CONTROLLERS} controllers; remove controllers"
                    )));
                }
                names.push(id);
            }
            _ => {
                return Err(fail(format!(
                    "not `controller NAME`: {}",
                    clean(line.trim(), 40)
                )))
            }
        }
    }
    if names.is_empty() {
        return Err("controller registry names no controller; add one and start again".into());
    }
    names.sort_unstable();
    Ok(ControllerRegistry {
        sha256: oa_sha256::sha256(bytes),
        names,
    })
}

/// The scope settings a controller may keep. Each is absent until the controller has one.
// A7.2: cold struct, size guard waived; one per sign-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    /// Display brightness, percent (a step the display accepts).
    pub brightness_pct: Option<u8>,
    /// The viewing profile: pixel pitch in micrometres and viewing distance in millimetres.
    pub profile: Option<(u16, u16)>,
    /// The range in whole nautical miles.
    pub range_nm: Option<u16>,
    /// The centre of the view, latitude and longitude in 1e-7 degree.
    pub centre: Option<(i32, i32)>,
}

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

/// What a sign-in command asks.
// A7.2: cold enum, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInRequest {
    /// The digest of the registry file, logged first so a replay given another is refused.
    Config { sha256: [u8; 32] },
    /// `controller` takes the position; `restore` is their saved preferences, if they have any.
    SignIn {
        controller: ControllerName,
        restore: Option<Preferences>,
    },
    /// The controller at the position leaves it; the position's own settings return.
    SignOut,
    /// A relief is offered: the controller at the position stays, `incoming` is to read the briefing
    /// whose digest is `brief_sha256` and accept. Nothing about who holds the position changes.
    ReliefOffer {
        incoming: ControllerName,
        brief_sha256: [u8; 32],
    },
    /// The offered `incoming` accepts: the controller at the position leaves and `incoming` takes
    /// it, in one step. Refused unless a relief to `incoming` was offered and is not timed out.
    ReliefAccept {
        incoming: ControllerName,
        restore: Option<Preferences>,
    },
    /// The offer at the position is withdrawn; nothing else changes.
    ReliefCancel,
}

/// One sign-in command: the position (unit), the session time it is dated and the request.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInCommand {
    pub principal: u64,
    pub time_ns: i64,
    pub request: SignInRequest,
}

/// What an accepted command did.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInReceipt {
    pub audit_sequence: u64,
    pub outgoing: Option<ControllerName>,
    pub incoming: Option<ControllerName>,
    /// The outgoing controller's settings as the scope had them, to be saved.
    pub saved: Option<Preferences>,
    /// The settings of the restored preferences that the running scope cannot take now.
    pub not_applied: Vec<&'static str>,
    /// The brightness the scope now has.
    pub brightness_pct: Option<u8>,
}

/// A refused command and why.
// A7.2: cold struct, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInRefusal {
    pub reason: String,
    /// True when an audit record of the refusal was appended.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> SignInRefusal {
    SignInRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// A relief offered and not yet accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingRelief {
    incoming: ControllerName,
    offered_ns: i64,
    brief_sha256: [u8; 32],
}

impl PendingRelief {
    fn open_at(&self, time_ns: i64) -> bool {
        time_ns.saturating_sub(self.offered_ns) <= RELIEF_TIMEOUT_NS
    }
}

/// Who holds each position, kept by the runtime.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug)]
pub struct SignInSession {
    sha256: [u8; 32],
    names: Vec<ControllerName>,
    held: [Option<ControllerName>; POSITIONS],
    pending: [Option<PendingRelief>; POSITIONS],
    /// The scope's settings when the session was set up: the position's own.
    own: Option<Preferences>,
    /// The view the scope started with, range exact: what a controller with no saved range or
    /// centre, and every position after a sign-out, gets back.
    own_view: Option<ViewNow>,
}

/// The scope's view: centre in 1e-7 degrees and range in nautical miles.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewNow {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub range_nm: f64,
}

impl SignInSession {
    pub fn new(registry: &ControllerRegistry) -> Self {
        Self {
            sha256: registry.sha256,
            names: registry.names.clone(),
            held: [None; POSITIONS],
            pending: [None; POSITIONS],
            own: None,
            own_view: None,
        }
    }

    /// Notes the scope as it starts: the position's own settings, before any command changes them.
    pub(crate) fn set_own(&mut self, prefs: Preferences, view: ViewNow) {
        self.own = Some(prefs);
        self.own_view = Some(view);
    }

    pub fn config_sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// Whether the log was written under the registry this session has.
    pub fn check_config(&self, logged: &[u8; 32]) -> Result<(), String> {
        if *logged == self.sha256 {
            Ok(())
        } else {
            Err(format!(
                "the log was written under controller registry {} and this session has {}; start with the registry the log was written under",
                oa_sha256::to_hex(logged),
                oa_sha256::to_hex(&self.sha256)
            ))
        }
    }

    /// The controller a relief is offered to at a position and when it times out (session clock,
    /// ns); `None` when none is open at `time_ns`.
    pub fn relief_open(&self, unit: u32, time_ns: i64) -> Option<(ControllerName, i64)> {
        let at = usize::try_from(unit).ok()?.checked_sub(1)?;
        let offer = self.pending.get(at).copied().flatten()?;
        offer.open_at(time_ns).then(|| {
            (
                offer.incoming,
                offer.offered_ns.saturating_add(RELIEF_TIMEOUT_NS),
            )
        })
    }

    /// The controller at a position (unit 1 or 2).
    pub fn held_by(&self, unit: u32) -> Option<ControllerName> {
        let at = usize::try_from(unit).ok()?.checked_sub(1)?;
        self.held.get(at).copied().flatten()
    }
}

/// The text of a position's holder (`NONE` when empty), for the console row of an offer.
pub fn holder_name(name: Option<ControllerName>) -> String {
    holder_text(name)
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
impl SignInSession {
    pub(crate) fn test_apply(
        &mut self,
        current: &Preferences,
        cmd: &SignInCommand,
    ) -> Result<(), String> {
        let plan = plan(self, current, TEST_VIEW, false, cmd)?;
        self.held = plan.held;
        self.pending = plan.pending;
        Ok(())
    }
}

/// The text of a position's holder for a console row or a record.
fn holder_text(name: Option<ControllerName>) -> String {
    name.map_or_else(|| "NONE".to_owned(), |name| name_text(&name))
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

/// What a command would change, worked out on the state as it is.
struct Plan {
    held: [Option<ControllerName>; POSITIONS],
    pending: [Option<PendingRelief>; POSITIONS],
    own: Preferences,
    outgoing: Option<ControllerName>,
    incoming: Option<ControllerName>,
    saved: Option<Preferences>,
    not_applied: Vec<&'static str>,
    brightness_pct: Option<u8>,
    view: ViewGoal,
}

/// The view and profile the scope is to have after a command.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewGoal {
    pub view: ViewNow,
    /// A viewing profile to switch to, only when the scope can follow one.
    pub profile: Option<(u16, u16)>,
}

fn unit_slot(unit: u64) -> Result<usize, String> {
    usize::try_from(unit)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|at| *at < POSITIONS)
        .ok_or_else(|| "the position must be unit 1 or 2".to_owned())
}

/// The settings `restore` holds that the running scope cannot take. Brightness, range and centre
/// can always be changed; a viewing profile only while `profile_live` (every text row of the scope
/// follows one).
fn not_applied(
    restore: &Preferences,
    current: &Preferences,
    profile_live: bool,
) -> Vec<&'static str> {
    let mut out = Vec::new();
    if restore.profile.is_some() && restore.profile != current.profile && !profile_live {
        out.push("PROFILE");
    }
    out
}

/// The incoming controller must be in the registry and not held at another unit.
fn check_incoming(
    session: &SignInSession,
    slot: usize,
    name: &ControllerName,
) -> Result<(), String> {
    if !session.names.contains(name) {
        return Err(format!(
            "{} is not in the controller registry; use a name from the registry",
            name_text(name)
        ));
    }
    for (other, holder) in session.held.iter().enumerate() {
        if *holder == Some(*name) && other != slot {
            return Err(format!(
                "{} is already signed in at unit {}",
                name_text(name),
                other.saturating_add(1)
            ));
        }
    }
    Ok(())
}

/// The plan of a relief offer or its cancel: only the pending offer changes, never the holder.
fn plan_offer_step(
    session: &SignInSession,
    current: &Preferences,
    now: ViewNow,
    cmd: &SignInCommand,
    slot: usize,
) -> Result<Plan, String> {
    let mut pending = session.pending;
    let held = session.held;
    let outgoing = held.get(slot).copied().flatten();
    let incoming = match &cmd.request {
        SignInRequest::ReliefOffer {
            incoming,
            brief_sha256,
        } => {
            let Some(holder) = outgoing else {
                return Err(format!(
                    "no controller is signed in at unit {} to relieve; use SIGNIN",
                    cmd.principal
                ));
            };
            if holder == *incoming {
                return Err(format!(
                    "{} already holds unit {}",
                    name_text(incoming),
                    cmd.principal
                ));
            }
            check_incoming(session, slot, incoming)?;
            if *brief_sha256 == NO_BRIEFING {
                return Err(BRIEF_NOT_BUILT.to_owned());
            }
            if let Some(open) = session
                .pending
                .get(slot)
                .copied()
                .flatten()
                .filter(|offer| offer.open_at(cmd.time_ns))
            {
                return Err(format!(
                    "a relief to {} is already offered at unit {}: CANCEL RELIEF first",
                    name_text(&open.incoming),
                    cmd.principal
                ));
            }
            if let Some(at) = pending.get_mut(slot) {
                *at = Some(PendingRelief {
                    incoming: *incoming,
                    offered_ns: cmd.time_ns,
                    brief_sha256: *brief_sha256,
                });
            }
            Some(*incoming)
        }
        _ => {
            if session.pending.get(slot).copied().flatten().is_none() {
                return Err(format!("no relief is offered at unit {}", cmd.principal));
            }
            if let Some(at) = pending.get_mut(slot) {
                *at = None;
            }
            None
        }
    };
    Ok(Plan {
        held,
        pending,
        own: session.own.unwrap_or(*current),
        outgoing,
        incoming,
        saved: None,
        not_applied: Vec::new(),
        brightness_pct: current.brightness_pct,
        view: ViewGoal {
            view: now,
            profile: None,
        },
    })
}

fn plan(
    session: &SignInSession,
    current: &Preferences,
    now: ViewNow,
    profile_live: bool,
    cmd: &SignInCommand,
) -> Result<Plan, String> {
    let slot = unit_slot(cmd.principal)?;
    let own = session.own.unwrap_or(*current);
    let mut held = session.held;
    let outgoing = held.get(slot).copied().flatten();
    let check_incoming = |name: &ControllerName| check_incoming(session, slot, name);
    let mut pending = session.pending;
    let (incoming, restore, saved) = match &cmd.request {
        SignInRequest::Config { .. } => return Err("not a sign-in; REPORT TO TECHNICIAN".into()),
        SignInRequest::ReliefOffer { .. } | SignInRequest::ReliefCancel => {
            return plan_offer_step(session, current, now, cmd, slot)
        }
        SignInRequest::SignIn {
            controller,
            restore,
        } => {
            check_incoming(controller)?;
            if let Some(holder) = outgoing {
                return Err(format!(
                    "unit {} is held by {}: use RELIEF",
                    cmd.principal,
                    name_text(&holder)
                ));
            }
            (Some(*controller), *restore, None)
        }
        SignInRequest::SignOut => {
            if outgoing.is_none() {
                return Err(format!(
                    "no controller is signed in at unit {}",
                    cmd.principal
                ));
            }
            if let Some(at) = pending.get_mut(slot) {
                *at = None;
            }
            (None, None, Some(*current))
        }
        SignInRequest::ReliefAccept { incoming, restore } => {
            let Some(holder) = outgoing else {
                return Err(format!(
                    "no controller is signed in at unit {} to relieve; use SIGNIN",
                    cmd.principal
                ));
            };
            if holder == *incoming {
                return Err(format!(
                    "{} already holds unit {}",
                    name_text(incoming),
                    cmd.principal
                ));
            }
            check_incoming(incoming)?;
            let Some(offer) = session.pending.get(slot).copied().flatten() else {
                return Err(format!(
                    "no relief is offered at unit {}: RELIEF {} {} first",
                    cmd.principal,
                    cmd.principal,
                    name_text(incoming)
                ));
            };
            if offer.incoming != *incoming {
                return Err(format!(
                    "the relief offered at unit {} is to {}, not {}; enter ACCEPT RELIEF {} {}",
                    cmd.principal,
                    name_text(&offer.incoming),
                    name_text(incoming),
                    cmd.principal,
                    name_text(&offer.incoming)
                ));
            }
            if !offer.open_at(cmd.time_ns) {
                return Err(format!(
                    "the relief offered at unit {} timed out; enter RELIEF {} {} again",
                    cmd.principal,
                    cmd.principal,
                    name_text(&offer.incoming)
                ));
            }
            if let Some(at) = pending.get_mut(slot) {
                *at = None;
            }
            (Some(*incoming), *restore, Some(*current))
        }
    };
    if let Some(at) = held.get_mut(slot) {
        *at = incoming;
    }
    // The settings the scope has after: the restored brightness, or the position's own.
    let brightness_pct = restore.map_or(own.brightness_pct, |prefs| {
        prefs.brightness_pct.or(own.brightness_pct)
    });
    let not_applied = restore
        .as_ref()
        .map(|prefs| not_applied(prefs, current, profile_live))
        .unwrap_or_default();
    // The view the scope has after: the restored range and centre, else the position's own.
    let own_view = session.own_view.unwrap_or(now);
    let view = ViewNow {
        lat_e7: restore
            .and_then(|prefs| prefs.centre)
            .map_or(own_view.lat_e7, |c| c.0),
        lon_e7: restore
            .and_then(|prefs| prefs.centre)
            .map_or(own_view.lon_e7, |c| c.1),
        range_nm: restore
            .and_then(|prefs| prefs.range_nm)
            .map_or(own_view.range_nm, f64::from),
    };
    let profile = restore
        .and_then(|prefs| prefs.profile)
        .filter(|_| profile_live);
    Ok(Plan {
        held,
        pending,
        own,
        outgoing,
        incoming,
        saved,
        not_applied,
        brightness_pct,
        view: ViewGoal { view, profile },
    })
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
                holder_text(plan.outgoing),
                holder_text(plan.incoming),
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
) -> Result<Taken, SignInRefusal> {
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
    unit_slot(cmd.principal).map_err(refuse)?;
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
        Some(_) if clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        Some(live) => plan(live, scope.0, scope.1, scope.2, cmd),
    };
    let event = audit_event(cmd, time_ns, role, outcome.as_ref().map_err(String::as_str))
        .map_err(refuse)?;
    match crate::entry_audit::append_receipt(&audit.audit_log, audit.checkpoint, event) {
        Ok((checkpoint, receipt)) => {
            audit.checkpoint = checkpoint;
            match outcome {
                Ok(plan) => {
                    if let Some(live) = session.as_deref_mut() {
                        live.held = plan.held;
                        live.pending = plan.pending;
                        live.own = Some(plan.own);
                    }
                    Ok(Taken {
                        brightness_pct: plan.brightness_pct,
                        view: plan.view,
                        receipt: SignInReceipt {
                            audit_sequence: receipt.sequence(),
                            outgoing: plan.outgoing,
                            incoming: plan.incoming,
                            saved: plan.saved,
                            not_applied: plan.not_applied,
                            brightness_pct: plan.brightness_pct,
                        },
                    })
                }
                Err(reason) => Err(SignInRefusal {
                    reason,
                    audited: true,
                }),
            }
        }
        Err(error) => Err(match outcome {
            // The record is not on the chain, so the command does not take effect.
            Ok(_) => refuse(format!(
                "sign-in audit append: {error:?}; REPORT TO TECHNICIAN"
            )),
            Err(reason) => refuse(format!(
                "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
            )),
        }),
    }
}

/// What the console says of a taken command.
pub fn receipt_line(unit: u32, kind: &str, receipt: &SignInReceipt) -> String {
    let mut line = format!(
        "{kind} UNIT {unit} {} TO {} AUDIT {}",
        holder_text(receipt.outgoing),
        holder_text(receipt.incoming),
        receipt.audit_sequence
    );
    if !receipt.not_applied.is_empty() {
        let _ = write!(line, " NOT APPLIED {}", receipt.not_applied.join(" "));
    }
    line
}

/// A console sign-in action.
// A7.2: cold enum, size guard waived; one per console row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInAction {
    SignIn {
        unit: u32,
        controller: ControllerName,
    },
    SignOut {
        unit: u32,
    },
    /// `RELIEF unit NAME`: offers the relief and shows the briefing.
    Relief {
        unit: u32,
        controller: ControllerName,
    },
    /// `ACCEPT RELIEF unit NAME`: the incoming controller takes the position.
    ReliefAccept {
        unit: u32,
        controller: ControllerName,
    },
    /// `CANCEL RELIEF unit`: withdraws the offer.
    ReliefCancel {
        unit: u32,
    },
    /// `BRIEF unit page`: shows one page of the briefing of the offer open at the position. A read:
    /// nothing is logged or changed.
    ReliefBrief {
        unit: u32,
        page: usize,
    },
}

/// Reads `SIGNIN unit NAME`, `SIGNOUT unit`, `RELIEF unit NAME`, `ACCEPT RELIEF unit NAME`,
/// `CANCEL RELIEF unit` and `BRIEF unit page`; `None` when the words are none of these.
pub fn parse_signin(fields: &[&str]) -> Option<Result<SignInAction, String>> {
    let verb = *fields.first()?;
    let relief_pair = matches!(fields, ["ACCEPT" | "CANCEL", "RELIEF", ..]);
    if !["SIGNIN", "SIGNOUT", "RELIEF", "BRIEF"].contains(&verb) && !relief_pair {
        return None;
    }
    let verb = if relief_pair {
        fields.first().copied()?
    } else {
        verb
    };
    let unit = |text: &str| -> Result<u32, String> {
        match text.parse::<u32>() {
            Ok(unit @ 1..=2) => Ok(unit),
            _ => Err(format!("{verb} takes unit 1 or 2")),
        }
    };
    Some(match fields {
        ["SIGNIN", u, name] => unit(u).and_then(|unit| {
            parse_name(name)
                .map(|controller| SignInAction::SignIn { unit, controller })
                .map_err(|_| {
                    "SIGNIN takes a controller of one to eight capital letters or digits".to_owned()
                })
        }),
        ["SIGNOUT", u] => unit(u).map(|unit| SignInAction::SignOut { unit }),
        ["RELIEF", u, name] => unit(u).and_then(|unit| {
            parse_name(name)
                .map(|controller| SignInAction::Relief { unit, controller })
                .map_err(|_| {
                    "RELIEF takes a controller of one to eight capital letters or digits".to_owned()
                })
        }),
        ["ACCEPT", "RELIEF", u, name] => unit(u).and_then(|unit| {
            parse_name(name)
                .map(|controller| SignInAction::ReliefAccept { unit, controller })
                .map_err(|_| {
                    "ACCEPT RELIEF takes a controller of one to eight capital letters or digits"
                        .to_owned()
                })
        }),
        ["CANCEL", "RELIEF", u] => unit(u).map(|unit| SignInAction::ReliefCancel { unit }),
        ["BRIEF", u, page] => unit(u).and_then(|unit| {
            page.parse::<usize>()
                .ok()
                .filter(|page| *page >= 1)
                .map(|page| SignInAction::ReliefBrief { unit, page })
                .ok_or_else(|| "BRIEF takes a page number from 1".to_owned())
        }),
        _ => Err(
            "SIGNIN unit NAME, SIGNOUT unit, RELIEF unit NAME, ACCEPT RELIEF unit NAME, CANCEL RELIEF unit, BRIEF unit page"
                .to_owned(),
        ),
    })
}
