//! Sign-in per position (OA-FLT-066), the part that is state and text: who holds each position, the
//! relief offer and its timeout, the plan of every command and the words the console answers with.
//! Core: no file, no audit, no clock. The operated console (`oa-regional-session`) keeps the registry
//! and preference files, the audit record that is on the chain before a plan takes effect, and the
//! command's time checks; the web demo runs the same plan on its own positions.
//!
//! * A session names how many positions it has: two for the console (units 1 and 2, `POSITIONS`),
//!   up to [`MAX_POSITIONS`] for another host. At most one controller holds a position and a
//!   controller holds at most one.
//! * A relief is one record: the outgoing controller signs out and the incoming one signs in as a
//!   single step that is wholly taken or wholly refused. It touches no sector, hold, handoff,
//!   alert control or flight; only who holds the position changes.
//! * Preferences are only settings the scope already has: brightness, the viewing profile, range
//!   and centre. A controller with no saved preferences, and every position after a sign-out, has
//!   the position's own brightness.

use crate::core::text::{name_text, parse_name};
use core::fmt::Write;

mod state;
pub use state::{preferences_decode, preferences_encode, signin_decode, signin_encode};

/// The reason every command gets when the run gave no controller registry.
pub const NOT_CONFIGURED: &str = "sign-in not configured; start with a controller registry";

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

/// The local positions: units 1 and 2.
pub const POSITIONS: usize = 2;

/// The most positions a session can name: as many as a sector plan and a principal registry hold.
pub const MAX_POSITIONS: usize = 128;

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
    /// A registry of `names` read from bytes whose digest is `sha256`; the caller has checked the names.
    pub const fn new(sha256: [u8; 32], names: Vec<ControllerName>) -> Self {
        Self { sha256, names }
    }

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

/// A relief offered and not yet accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingRelief {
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
    /// How many positions the session has, 1 to [`MAX_POSITIONS`].
    positions: usize,
    /// One slot a position, four at the least, as every state written has them.
    held: Vec<Option<ControllerName>>,
    pending: Vec<Option<PendingRelief>>,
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
    /// A session of the console's [`POSITIONS`] positions.
    pub fn new(registry: &ControllerRegistry) -> Self {
        Self::with_positions(registry, POSITIONS)
    }

    /// A session of `positions` positions, held to 1 to [`MAX_POSITIONS`].
    pub fn with_positions(registry: &ControllerRegistry, positions: usize) -> Self {
        let positions = positions.clamp(1, MAX_POSITIONS);
        let slots = positions.max(4);
        Self {
            sha256: registry.sha256,
            names: registry.names.clone(),
            positions,
            held: vec![None; slots],
            pending: vec![None; slots],
            own: None,
            own_view: None,
        }
    }

    /// The number of positions.
    pub const fn positions(&self) -> usize {
        self.positions
    }

    /// Notes the scope as it starts: the position's own settings, before any command changes them.
    pub fn set_own(&mut self, prefs: Preferences, view: ViewNow) {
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
                oa_sha256::core::hex::Hex(logged),
                oa_sha256::core::hex::Hex(&self.sha256)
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

    /// The controller at a position (unit 1 or 2 on the console).
    pub fn held_by(&self, unit: u32) -> Option<ControllerName> {
        let at = usize::try_from(unit).ok()?.checked_sub(1)?;
        self.held.get(at).copied().flatten()
    }

    /// Takes a plan made by [`plan`] on this session: the holders, the open offers and the
    /// position's own settings. The caller has put the record of it where its records go first.
    pub fn take(&mut self, plan: &Plan) {
        self.held.clone_from(&plan.held);
        self.pending.clone_from(&plan.pending);
        self.own = Some(plan.own);
    }
}

/// The text of a position's holder (`NONE` when empty), for the console row of an offer.
pub fn holder_name(name: Option<ControllerName>) -> String {
    holder_text(name)
}

/// The text of a position's holder for a console row or a record.
fn holder_text(name: Option<ControllerName>) -> String {
    name.map_or_else(|| "NONE".to_owned(), |name| name_text(&name))
}

impl Plan {
    /// What a taken command did, with the sequence number of its record.
    pub fn receipt(self, audit_sequence: u64) -> SignInReceipt {
        SignInReceipt {
            audit_sequence,
            outgoing: self.outgoing,
            incoming: self.incoming,
            saved: self.saved,
            not_applied: self.not_applied,
            brightness_pct: self.brightness_pct,
        }
    }
}

/// What a command would change, worked out on the state as it is.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug)]
pub struct Plan {
    pub held: Vec<Option<ControllerName>>,
    pub pending: Vec<Option<PendingRelief>>,
    pub own: Preferences,
    pub outgoing: Option<ControllerName>,
    pub incoming: Option<ControllerName>,
    pub saved: Option<Preferences>,
    pub not_applied: Vec<&'static str>,
    pub brightness_pct: Option<u8>,
    pub view: ViewGoal,
}

/// The view and profile the scope is to have after a command.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewGoal {
    pub view: ViewNow,
    /// A viewing profile to switch to, only when the scope can follow one.
    pub profile: Option<(u16, u16)>,
}

/// The slot of a unit; the words say "unit 1 or 2" for the console's two positions.
pub fn unit_slot(unit: u64, positions: usize) -> Result<usize, String> {
    usize::try_from(unit)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|at| *at < positions.min(MAX_POSITIONS))
        .ok_or_else(|| units_text(positions))
}

/// `the position must be unit 1 or 2`, or `unit 1 to N` for more positions.
#[rustfmt::skip]
fn units_text(positions: usize) -> String {
    if positions == POSITIONS {
        "the position must be unit 1 or 2".to_owned()
    } else {
        format!(
            "the position must be unit 1 to {positions}"
        )
    }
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
    let mut pending = session.pending.clone();
    let held = session.held.clone();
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

/// Works out what `cmd` would change on `session`, or why it is refused. Nothing changes until
/// [`SignInSession::take`].
pub fn plan(
    session: &SignInSession,
    current: &Preferences,
    now: ViewNow,
    profile_live: bool,
    cmd: &SignInCommand,
) -> Result<Plan, String> {
    let slot = unit_slot(cmd.principal, session.positions)?;
    let own = session.own.unwrap_or(*current);
    let mut held = session.held.clone();
    let outgoing = held.get(slot).copied().flatten();
    let check_incoming = |name: &ControllerName| check_incoming(session, slot, name);
    let mut pending = session.pending.clone();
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

/// The word the console puts before the sequence number of the audit record of a taken command.
pub static AUDIT_WORD: &str = "AUDIT";

/// What the console says of a taken command.
pub fn receipt_line(unit: u32, kind: &str, receipt: &SignInReceipt) -> String {
    receipt_line_as(unit, kind, receipt, AUDIT_WORD)
}

/// [`receipt_line`] with another word for the number: a host with no audit chain counts its entries
/// and says `ENTRY`, so the line does not claim a record that is not there.
pub fn receipt_line_as(unit: u32, kind: &str, receipt: &SignInReceipt, word: &str) -> String {
    let mut line = format!(
        "{kind} UNIT {unit} {} TO {} {word} {}",
        holder_text(receipt.outgoing),
        holder_text(receipt.incoming),
        receipt.audit_sequence
    );
    if !receipt.not_applied.is_empty() {
        let _ = write!(line, " NOT APPLIED {}", receipt.not_applied.join(" "));
    }
    line
}

/// The row of a taken relief offer: it names the offer and says how to read the briefing, a page at
/// a time (`BRIEF`), and how long the offer stays open.
pub fn relief_offer_row(unit: u32, receipt: &SignInReceipt, pages: usize, word: &str) -> String {
    format!(
        "RELIEF {unit} {} TO {} OFFERED {word} {} | READ: BRIEF {unit} 1 TO {pages} | ACCEPT RELIEF {unit} {} IN {} S",
        holder_text(receipt.outgoing),
        holder_text(receipt.incoming),
        receipt.audit_sequence,
        holder_text(receipt.incoming),
        RELIEF_TIMEOUT_NS / 1_000_000_000,
    )
}

/// The row of a taken `CANCEL RELIEF`.
pub fn cancel_row(unit: u32, receipt: &SignInReceipt, word: &str) -> String {
    format!(
        "CANCEL RELIEF UNIT {unit} OFFER WITHDRAWN {word} {}",
        receipt.audit_sequence
    )
}

/// The refusal of `BRIEF` when no relief is offered at the unit.
#[rustfmt::skip]
pub fn brief_none_offered(unit: u32) -> String {
    format!(
        "BRIEF REFUSED: no relief is offered at unit {unit}; enter RELIEF {unit} NAME first"
    )
}

/// The refusal of `BRIEF` for a page the briefing does not have.
pub fn brief_page_missing(unit: u32, pages: usize) -> String {
    format!(
        "BRIEF REFUSED: the briefing at unit {unit} has pages 1 to {pages}; enter BRIEF {unit} and one of them"
    )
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
    parse_signin_for(fields, POSITIONS)
}

/// The rule for a unit in a session of `positions` positions, whether read from typed text or
/// carried in a request; `verb` is the word the refusal starts with (`ACCEPT` and `CANCEL` for the
/// two relief entries that name a unit).
pub fn check_unit(unit: u32, verb: &str, positions: usize) -> Result<u32, String> {
    if usize::try_from(unit).is_ok_and(|n| (1..=positions).contains(&n)) {
        Ok(unit)
    } else if positions == POSITIONS {
        Err(format!("{verb} takes unit 1 or 2"))
    } else {
        Err(format!("{verb} takes unit 1 to {positions}"))
    }
}

/// The rule for a page of the relief brief, whether read from typed text or carried in a request.
pub fn check_page(page: usize) -> Result<usize, String> {
    if page >= 1 {
        Ok(page)
    } else {
        Err("BRIEF takes a page number from 1".to_owned())
    }
}

/// [`parse_signin`] for a session of `positions` positions: the unit is 1 to `positions`.
pub fn parse_signin_for(fields: &[&str], positions: usize) -> Option<Result<SignInAction, String>> {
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
    let unit = |text: &str| check_unit(text.parse::<u32>().unwrap_or(0), verb, positions);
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
            check_page(page.parse::<usize>().unwrap_or(0))
                .map(|page| SignInAction::ReliefBrief { unit, page })
        }),
        _ => Err(
            "SIGNIN unit NAME, SIGNOUT unit, RELIEF unit NAME, ACCEPT RELIEF unit NAME, CANCEL RELIEF unit, BRIEF unit page"
                .to_owned(),
        ),
    })
}

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> ControllerName {
        parse_name(text).unwrap()
    }

    fn registry() -> ControllerRegistry {
        ControllerRegistry::new(
            [7; 32],
            vec![n("ALPHA"), n("BRAVO"), n("CHARLIE"), n("DELTA")],
        )
    }

    const VIEW: ViewNow = ViewNow {
        lat_e7: 10,
        lon_e7: 20,
        range_nm: 30.0,
    };

    fn cmd(unit: u64, time_ns: i64, request: SignInRequest) -> SignInCommand {
        SignInCommand {
            principal: unit,
            time_ns,
            request,
        }
    }

    fn sign_in(name: &str) -> SignInRequest {
        SignInRequest::SignIn {
            controller: n(name),
            restore: None,
        }
    }

    fn offer(name: &str) -> SignInRequest {
        SignInRequest::ReliefOffer {
            incoming: n(name),
            brief_sha256: [9; 32],
        }
    }

    fn accept(name: &str) -> SignInRequest {
        SignInRequest::ReliefAccept {
            incoming: n(name),
            restore: None,
        }
    }

    /// Runs `request` at `unit` and takes it when it is accepted.
    fn run(
        session: &mut SignInSession,
        unit: u64,
        time_ns: i64,
        request: SignInRequest,
    ) -> Result<Plan, String> {
        let planned = plan(
            session,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(unit, time_ns, request),
        )?;
        session.take(&planned);
        Ok(planned)
    }

    fn refusal(session: &SignInSession, unit: u64, time_ns: i64, request: SignInRequest) -> String {
        plan(
            session,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(unit, time_ns, request),
        )
        .unwrap_err()
    }

    fn session(positions: usize) -> SignInSession {
        SignInSession::with_positions(&registry(), positions)
    }

    // Derivation: a sign-in names the controller, takes an empty position and changes no other.
    // REQ: OA-FLT-066
    #[test]
    fn a_sign_in_takes_an_empty_position_and_no_other() {
        let mut s = session(4);
        let planned = run(&mut s, 3, 1, sign_in("ALPHA")).unwrap();
        assert_eq!(
            (planned.outgoing, planned.incoming),
            (None, Some(n("ALPHA")))
        );
        assert_eq!(planned.saved, None);
        assert_eq!(planned.brightness_pct, None);
        assert_eq!(s.held_by(3), Some(n("ALPHA")));
        for unit in [1, 2, 4, 5, 0] {
            assert_eq!(s.held_by(unit), None, "unit {unit}");
        }
        assert_eq!(
            refusal(&s, 3, 2, sign_in("BRAVO")),
            "unit 3 is held by ALPHA: use RELIEF"
        );
        assert_eq!(
            refusal(&s, 1, 2, sign_in("ALPHA")),
            "ALPHA is already signed in at unit 3"
        );
        assert_eq!(
            refusal(&s, 1, 2, sign_in("ZULU")),
            "ZULU is not in the controller registry; use a name from the registry"
        );
        // A controller of the registry may sign in again at the unit it holds only through a relief.
        assert!(plan(
            &s,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(1, 2, sign_in("BRAVO"))
        )
        .is_ok());
    }

    // Derivation: the positions of a session are 1 to its count and the words say so.
    // REQ: OA-FLT-066
    #[test]
    fn the_units_of_a_session_are_one_to_its_positions() {
        let two = session(POSITIONS);
        let four = session(4);
        for unit in [0, 3, 5, u64::MAX] {
            assert_eq!(
                refusal(&two, unit, 1, sign_in("ALPHA")),
                "the position must be unit 1 or 2",
                "{unit}"
            );
        }
        assert_eq!(
            refusal(&four, 5, 1, sign_in("ALPHA")),
            "the position must be unit 1 to 4"
        );
        assert_eq!(
            refusal(&four, 0, 1, sign_in("ALPHA")),
            "the position must be unit 1 to 4"
        );
        for unit in 1..=4 {
            assert_eq!(unit_slot(unit, 4), Ok(usize::try_from(unit).unwrap() - 1));
        }
        assert_eq!(
            unit_slot(3, 2),
            Err("the position must be unit 1 or 2".to_owned())
        );
        // The most a session holds is MAX_POSITIONS, whatever it is asked for.
        assert_eq!(
            unit_slot(129, 200),
            Err("the position must be unit 1 to 200".to_owned())
        );
        assert_eq!(unit_slot(128, 200), Ok(127));
        assert_eq!(
            [
                session(0).positions(),
                session(1).positions(),
                session(4).positions(),
                session(200).positions(),
                SignInSession::new(&registry()).positions()
            ],
            [1, 1, 4, MAX_POSITIONS, POSITIONS]
        );
    }

    // Derivation: a sign-out empties the position, keeps the settings to save and drops an offer.
    // REQ: OA-FLT-066
    #[test]
    fn a_sign_out_empties_the_position_and_drops_its_offer() {
        let mut s = session(4);
        assert_eq!(
            refusal(&s, 2, 1, SignInRequest::SignOut),
            "no controller is signed in at unit 2"
        );
        run(&mut s, 2, 1, sign_in("ALPHA")).unwrap();
        run(&mut s, 2, 2, offer("BRAVO")).unwrap();
        assert!(s.relief_open(2, 3).is_some());
        let current = Preferences {
            brightness_pct: Some(60),
            ..Preferences::default()
        };
        let planned = plan(
            &s,
            &current,
            VIEW,
            false,
            &cmd(2, 4, SignInRequest::SignOut),
        )
        .unwrap();
        assert_eq!(
            (planned.outgoing, planned.incoming),
            (Some(n("ALPHA")), None)
        );
        assert_eq!(planned.saved, Some(current));
        s.take(&planned);
        assert_eq!(s.held_by(2), None);
        assert_eq!(s.relief_open(2, 5), None);
    }

    // Derivation: an offer changes no holder, is refused for each reason in turn, and ends at its timeout.
    // REQ: OA-FLT-066
    #[test]
    fn a_relief_offer_waits_for_the_incoming_controller_and_times_out() {
        let mut s = session(2);
        assert_eq!(
            refusal(&s, 1, 1, offer("BRAVO")),
            "no controller is signed in at unit 1 to relieve; use SIGNIN"
        );
        run(&mut s, 1, 1, sign_in("ALPHA")).unwrap();
        assert_eq!(
            refusal(&s, 1, 2, offer("ALPHA")),
            "ALPHA already holds unit 1"
        );
        assert_eq!(
            refusal(&s, 1, 2, offer("ZULU")),
            "ZULU is not in the controller registry; use a name from the registry"
        );
        assert_eq!(
            refusal(
                &s,
                1,
                2,
                SignInRequest::ReliefOffer {
                    incoming: n("BRAVO"),
                    brief_sha256: NO_BRIEFING
                }
            ),
            BRIEF_NOT_BUILT
        );
        let planned = run(&mut s, 1, 1_000, offer("BRAVO")).unwrap();
        assert_eq!(
            (planned.outgoing, planned.incoming),
            (Some(n("ALPHA")), Some(n("BRAVO")))
        );
        assert_eq!(planned.saved, None);
        assert_eq!(s.held_by(1), Some(n("ALPHA")));
        assert_eq!(
            s.relief_open(1, 1_000),
            Some((n("BRAVO"), 1_000 + RELIEF_TIMEOUT_NS))
        );
        assert_eq!(
            s.relief_open(1, 1_000 + RELIEF_TIMEOUT_NS),
            Some((n("BRAVO"), 1_000 + RELIEF_TIMEOUT_NS))
        );
        assert_eq!(s.relief_open(1, 1_001 + RELIEF_TIMEOUT_NS), None);
        assert_eq!(s.relief_open(2, 1_000), None);
        assert_eq!(s.relief_open(0, 1_000), None);
        assert_eq!(
            refusal(&s, 1, 2_000, offer("CHARLIE")),
            "a relief to BRAVO is already offered at unit 1: CANCEL RELIEF first"
        );
        // At the timeout it is open still; a tick after it a new offer is taken.
        assert!(plan(
            &s,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(1, 1_000 + RELIEF_TIMEOUT_NS, offer("CHARLIE"))
        )
        .is_err());
        assert!(plan(
            &s,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(1, 1_001 + RELIEF_TIMEOUT_NS, offer("CHARLIE"))
        )
        .is_ok());
    }

    // Derivation: the incoming controller takes the position in one step, only as offered and in time.
    // REQ: OA-FLT-066
    #[test]
    fn a_relief_is_taken_whole_as_offered_and_in_time() {
        let mut s = session(4);
        assert_eq!(
            refusal(&s, 4, 1, accept("BRAVO")),
            "no controller is signed in at unit 4 to relieve; use SIGNIN"
        );
        run(&mut s, 4, 1, sign_in("ALPHA")).unwrap();
        assert_eq!(
            refusal(&s, 4, 2, accept("ALPHA")),
            "ALPHA already holds unit 4"
        );
        assert_eq!(
            refusal(&s, 4, 2, accept("ZULU")),
            "ZULU is not in the controller registry; use a name from the registry"
        );
        assert_eq!(
            refusal(&s, 4, 2, accept("BRAVO")),
            "no relief is offered at unit 4: RELIEF 4 BRAVO first"
        );
        run(&mut s, 4, 10, offer("BRAVO")).unwrap();
        assert_eq!(
            refusal(&s, 4, 11, accept("CHARLIE")),
            "the relief offered at unit 4 is to BRAVO, not CHARLIE; enter ACCEPT RELIEF 4 BRAVO"
        );
        assert_eq!(
            refusal(&s, 4, 11 + RELIEF_TIMEOUT_NS, accept("BRAVO")),
            "the relief offered at unit 4 timed out; enter RELIEF 4 BRAVO again"
        );
        assert!(plan(
            &s,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(4, 10 + RELIEF_TIMEOUT_NS, accept("BRAVO"))
        )
        .is_ok());
        let current = Preferences {
            brightness_pct: Some(55),
            ..Preferences::default()
        };
        let planned = plan(&s, &current, VIEW, false, &cmd(4, 12, accept("BRAVO"))).unwrap();
        assert_eq!(
            (planned.outgoing, planned.incoming),
            (Some(n("ALPHA")), Some(n("BRAVO")))
        );
        assert_eq!(planned.saved, Some(current));
        s.take(&planned);
        assert_eq!(s.held_by(4), Some(n("BRAVO")));
        assert_eq!(s.relief_open(4, 13), None);
        // Another unit's holder is not relieved by it.
        run(&mut s, 1, 14, sign_in("CHARLIE")).unwrap();
        assert_eq!(s.held_by(1), Some(n("CHARLIE")));
        assert_eq!(s.held_by(4), Some(n("BRAVO")));
    }

    // Derivation: a cancel needs an offer and removes only it.
    // REQ: OA-FLT-066
    #[test]
    fn a_cancel_withdraws_the_offer_and_nothing_else() {
        let mut s = session(2);
        run(&mut s, 1, 1, sign_in("ALPHA")).unwrap();
        assert_eq!(
            refusal(&s, 1, 2, SignInRequest::ReliefCancel),
            "no relief is offered at unit 1"
        );
        run(&mut s, 1, 3, offer("BRAVO")).unwrap();
        let planned = run(&mut s, 1, 4, SignInRequest::ReliefCancel).unwrap();
        assert_eq!(
            (planned.outgoing, planned.incoming),
            (Some(n("ALPHA")), None)
        );
        assert_eq!(s.held_by(1), Some(n("ALPHA")));
        assert_eq!(s.relief_open(1, 5), None);
        assert_eq!(
            refusal(&s, 1, 6, SignInRequest::Config { sha256: [0; 32] }),
            "not a sign-in; REPORT TO TECHNICIAN"
        );
    }

    // Derivation: restored settings give the scope its brightness, range and centre, a profile only when the
    // scope can follow one, and the position's own settings return when there are none.
    // REQ: OA-FLT-066
    #[test]
    fn restored_settings_reach_the_scope_and_a_profile_only_when_it_can_follow() {
        let mut s = session(2);
        s.set_own(
            Preferences {
                brightness_pct: Some(70),
                ..Preferences::default()
            },
            ViewNow {
                lat_e7: 1,
                lon_e7: 2,
                range_nm: 99.0,
            },
        );
        let restore = Preferences {
            brightness_pct: Some(40),
            profile: Some((250, 600)),
            range_nm: Some(120),
            centre: Some((5, 6)),
        };
        let current = Preferences::default();
        let command = cmd(
            1,
            1,
            SignInRequest::SignIn {
                controller: n("ALPHA"),
                restore: Some(restore),
            },
        );
        let fixed = plan(&s, &current, VIEW, false, &command).unwrap();
        assert_eq!(fixed.brightness_pct, Some(40));
        assert_eq!(fixed.not_applied, ["PROFILE"]);
        assert_eq!(fixed.view.profile, None);
        assert_eq!(
            fixed.view.view,
            ViewNow {
                lat_e7: 5,
                lon_e7: 6,
                range_nm: 120.0
            }
        );
        let live = plan(&s, &current, VIEW, true, &command).unwrap();
        assert!(live.not_applied.is_empty());
        assert_eq!(live.view.profile, Some((250, 600)));
        // A profile the scope already has is not "not applied".
        let same = Preferences {
            profile: Some((250, 600)),
            ..Preferences::default()
        };
        assert!(plan(&s, &same, VIEW, false, &command)
            .unwrap()
            .not_applied
            .is_empty());
        // No saved settings: the position's own brightness and view.
        let plain = plan(&s, &current, VIEW, false, &cmd(1, 1, sign_in("ALPHA"))).unwrap();
        assert_eq!(plain.brightness_pct, Some(70));
        assert_eq!(
            plain.view.view,
            ViewNow {
                lat_e7: 1,
                lon_e7: 2,
                range_nm: 99.0
            }
        );
        // With none noted at the start the scope as it is now is the position's own.
        let bare = session(2);
        let from_now = plan(&bare, &current, VIEW, false, &cmd(1, 1, sign_in("ALPHA"))).unwrap();
        assert_eq!(from_now.view.view, VIEW);
        assert_eq!(from_now.brightness_pct, None);
        let kept = Preferences {
            brightness_pct: Some(33),
            ..Preferences::default()
        };
        let own = plan(&bare, &kept, VIEW, false, &cmd(1, 1, sign_in("ALPHA"))).unwrap();
        assert_eq!(own.brightness_pct, Some(33));
        assert_eq!(own.own, kept);
        // A restored brightness of none falls back to the position's own.
        let only_range = SignInRequest::SignIn {
            controller: n("ALPHA"),
            restore: Some(Preferences {
                range_nm: Some(7),
                ..Preferences::default()
            }),
        };
        let own_bright = plan(&s, &current, VIEW, false, &cmd(1, 1, only_range)).unwrap();
        assert_eq!(own_bright.brightness_pct, Some(70));
        assert_eq!(own_bright.view.view.range_nm, 7.0);
        assert_eq!(
            (own_bright.view.view.lat_e7, own_bright.view.view.lon_e7),
            (1, 2)
        );
    }

    // Derivation: a plan gives its receipt and a session takes it whole.
    // REQ: OA-FLT-066
    #[test]
    fn a_plan_gives_its_receipt_and_the_session_takes_it_whole() {
        let mut s = session(4);
        let planned = run(&mut s, 1, 1, sign_in("DELTA")).unwrap();
        let again = plan(
            &s,
            &Preferences::default(),
            VIEW,
            false,
            &cmd(1, 2, SignInRequest::SignOut),
        )
        .unwrap();
        let receipt = again.clone().receipt(41);
        assert_eq!(
            receipt,
            SignInReceipt {
                audit_sequence: 41,
                outgoing: Some(n("DELTA")),
                incoming: None,
                saved: Some(Preferences::default()),
                not_applied: Vec::new(),
                brightness_pct: None,
            }
        );
        assert_eq!(planned.own, Preferences::default());
        let mut other = session(4);
        other.take(&again);
        assert_eq!(other.held_by(1), None);
        assert_eq!(s.config_sha256(), [7; 32]);
        assert_eq!(s.check_config(&[7; 32]), Ok(()));
        let wrong = s.check_config(&[8; 32]).unwrap_err();
        assert!(
            wrong.starts_with("the log was written under controller registry 08080808"),
            "{wrong}"
        );
        assert!(wrong.contains(" and this session has 07070707"), "{wrong}");
        assert!(
            wrong.ends_with("start with the registry the log was written under"),
            "{wrong}"
        );
        let registry = registry();
        assert_eq!(registry.sha256(), [7; 32]);
        assert_eq!(registry.names().len(), 4);
        assert!(registry.contains(&n("BRAVO")) && !registry.contains(&n("ECHO")));
    }

    // Derivation: the words of a taken command, with the console's `AUDIT` or a host's own word.
    // REQ: OA-FLT-066
    #[test]
    fn the_words_of_a_taken_command_are_the_consoles() {
        let receipt = SignInReceipt {
            audit_sequence: 12,
            outgoing: Some(n("ALPHA")),
            incoming: Some(n("BRAVO")),
            saved: None,
            not_applied: vec!["PROFILE"],
            brightness_pct: None,
        };
        assert_eq!(
            receipt_line(2, "ACCEPT RELIEF", &receipt),
            "ACCEPT RELIEF UNIT 2 ALPHA TO BRAVO AUDIT 12 NOT APPLIED PROFILE"
        );
        let plain = SignInReceipt {
            not_applied: Vec::new(),
            outgoing: None,
            ..receipt.clone()
        };
        assert_eq!(
            receipt_line_as(1, "SIGNIN", &plain, "ENTRY"),
            "SIGNIN UNIT 1 NONE TO BRAVO ENTRY 12"
        );
        assert_eq!(AUDIT_WORD, "AUDIT");
        assert_eq!(
            relief_offer_row(3, &receipt, 15, "ENTRY"),
            "RELIEF 3 ALPHA TO BRAVO OFFERED ENTRY 12 | READ: BRIEF 3 1 TO 15 | ACCEPT RELIEF 3 BRAVO IN 300 S"
        );
        assert_eq!(
            cancel_row(2, &receipt, "AUDIT"),
            "CANCEL RELIEF UNIT 2 OFFER WITHDRAWN AUDIT 12"
        );
        assert_eq!(holder_name(None), "NONE");
        assert_eq!(holder_name(Some(n("DELTA"))), "DELTA");
        assert_eq!(
            brief_none_offered(2),
            "BRIEF REFUSED: no relief is offered at unit 2; enter RELIEF 2 NAME first"
        );
        assert_eq!(
            brief_page_missing(1, 9),
            "BRIEF REFUSED: the briefing at unit 1 has pages 1 to 9; enter BRIEF 1 and one of them"
        );
        assert_eq!(
            NOT_CONFIGURED,
            "sign-in not configured; start with a controller registry"
        );
    }

    // Derivation: the entries are read as the console reads them, for the units of the session.
    // REQ: OA-FLT-066
    #[test]
    fn the_entries_are_read_for_the_units_of_the_session() {
        let read = |text: &str, positions: usize| {
            let fields: Vec<&str> = text.split_whitespace().collect();
            parse_signin_for(&fields, positions)
        };
        assert_eq!(
            read("SIGNIN 4 ALPHA", 4),
            Some(Ok(SignInAction::SignIn {
                unit: 4,
                controller: n("ALPHA")
            }))
        );
        assert_eq!(
            read("SIGNOUT 3", 4),
            Some(Ok(SignInAction::SignOut { unit: 3 }))
        );
        assert_eq!(
            read("RELIEF 1 BRAVO", 2),
            Some(Ok(SignInAction::Relief {
                unit: 1,
                controller: n("BRAVO")
            }))
        );
        assert_eq!(
            read("ACCEPT RELIEF 2 BRAVO", 2),
            Some(Ok(SignInAction::ReliefAccept {
                unit: 2,
                controller: n("BRAVO")
            }))
        );
        assert_eq!(
            read("CANCEL RELIEF 2", 2),
            Some(Ok(SignInAction::ReliefCancel { unit: 2 }))
        );
        assert_eq!(
            read("BRIEF 2 3", 2),
            Some(Ok(SignInAction::ReliefBrief { unit: 2, page: 3 }))
        );
        assert_eq!(
            read("BRIEF 2 0", 2).unwrap().unwrap_err(),
            "BRIEF takes a page number from 1"
        );
        assert_eq!(
            read("BRIEF 2 x", 2).unwrap().unwrap_err(),
            "BRIEF takes a page number from 1"
        );
        assert_eq!(
            read("SIGNIN 3 ALPHA", 2).unwrap().unwrap_err(),
            "SIGNIN takes unit 1 or 2"
        );
        assert_eq!(
            read("SIGNIN 0 ALPHA", 2).unwrap().unwrap_err(),
            "SIGNIN takes unit 1 or 2"
        );
        assert_eq!(
            read("SIGNIN 5 ALPHA", 4).unwrap().unwrap_err(),
            "SIGNIN takes unit 1 to 4"
        );
        assert_eq!(
            read("SIGNIN 0 ALPHA", 4).unwrap().unwrap_err(),
            "SIGNIN takes unit 1 to 4"
        );
        assert_eq!(
            read("SIGNOUT x", 4).unwrap().unwrap_err(),
            "SIGNOUT takes unit 1 to 4"
        );
        assert_eq!(
            read("ACCEPT RELIEF 7 BRAVO", 2).unwrap().unwrap_err(),
            "ACCEPT takes unit 1 or 2"
        );
        assert_eq!(
            read("CANCEL RELIEF 7", 2).unwrap().unwrap_err(),
            "CANCEL takes unit 1 or 2"
        );
        assert_eq!(
            read("SIGNIN 1 alpha", 2).unwrap().unwrap_err(),
            "SIGNIN takes a controller of one to eight capital letters or digits"
        );
        assert_eq!(
            read("RELIEF 1 alpha", 2).unwrap().unwrap_err(),
            "RELIEF takes a controller of one to eight capital letters or digits"
        );
        assert_eq!(
            read("ACCEPT RELIEF 1 alpha", 2).unwrap().unwrap_err(),
            "ACCEPT RELIEF takes a controller of one to eight capital letters or digits"
        );
        let all = "SIGNIN unit NAME, SIGNOUT unit, RELIEF unit NAME, ACCEPT RELIEF unit NAME, CANCEL RELIEF unit, BRIEF unit page";
        assert_eq!(read("SIGNIN 1", 2).unwrap().unwrap_err(), all);
        assert_eq!(read("ACCEPT RELIEF", 2).unwrap().unwrap_err(), all);
        assert_eq!(read("RELIEF 1", 2).unwrap().unwrap_err(), all);
        for other in ["SELECT 1", "ACCEPT OTHER 1", "HO_OFFER WEST", ""] {
            assert_eq!(read(other, 2), None, "{other}");
        }
        // The console's own reading is of two units.
        assert_eq!(
            parse_signin(&["SIGNIN", "3", "ALPHA"])
                .unwrap()
                .unwrap_err(),
            "SIGNIN takes unit 1 or 2"
        );
        assert!(matches!(
            parse_signin(&["SIGNIN", "2", "ALPHA"]),
            Some(Ok(_))
        ));
    }
}
