//! Sectors on the session (shell, OA-FLT-063): which position holds each basic sector, changed by
//! a controller from one named principal and recorded in the audit log before it takes effect.
//! The library (`oa_sector_plan`) owns the rules and the plan; this module checks the principal,
//! asks the library on a copy of the state, appends the audit record and only then keeps the copy.
//!
//! * The sectors, the positions and the first assignment come from the caller (`--sector-config`).
//!   Without it there is no plan, nothing is reserved and every command is refused with
//!   [`NOT_CONFIGURED`]. Names are one to eight capital letters or digits, as the display draws a
//!   unit; an owner the source gives otherwise is not drawable, so it is counted doubtful.
//! * The flight table's owner is the controlling unit and sector as the source states it. A sector
//!   move never changes it: it changes only which position holds a sector. A flight's position is
//!   the holder of its owner sector. The library's transfers are shown as what changed for the
//!   controllers (these flights now belong to position X), never written back as ownership.
//! * Each flight held is counted once: given to the library, outside (its owner, or the sector its
//!   open handoff goes to, is not a registered sector, as in another facility), without an owner,
//!   or with an owner or handoff the source called doubtful. The four add up to the flights held.
//!   More than the library's 4,096 flights is refused by name with both numbers, never cut.
//! * A handoff the plan flags as needing action is remembered by flight, and listed by ident (three
//!   then `+n`) until the handoff ends, the flight goes, or the next accepted change judges it
//!   again. No time clears it.
//! * Memory reserved when a config is given: the plan (about 2.5 KiB) and a list of at most 4,096
//!   remembered handoffs of about 80 bytes (320 KiB). A command copies both and allocates a list of
//!   at most 4,096 flight facts, a plan of at most 4,096 items and the output lines, once, for that
//!   command. Work: one pass over the flight table, one sort of at most 4,096 flights and one
//!   binary search per flight and sector in the library, and one pass over the remembered list.

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::holds::{clean, ident_text};
use oa_audit_core::Event;
use oa_flight::FlightKey;
use oa_sector_plan::{
    Assignment, Change, FlightRecord, HandoffFlag, Owner, PlanItem, PositionId, Refusal, SectorId,
    SectorPlan, MAX_FLIGHTS, MAX_POSITIONS, MAX_SECTORS,
};
use std::fmt::Write as _;

mod state;
pub(crate) use state::{sector_session_decode, sector_session_encode};
pub(crate) mod legacy;
mod source;
pub use source::Source;

/// The reason every command gets when the run gave no sector config.
pub const NOT_CONFIGURED: &str = "sectors not configured; start with a sector config";

/// The most bytes a sector config file may hold.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// The first version of a configured plan.
const FIRST_VERSION: u64 = 1;

/// Idents of handoffs needing action that a row names before it counts the rest.
const IDENTS_SHOWN: usize = 3;

/// The controller-facing words for each library refusal. No wildcard: a new one does not compile
/// until it has its words.
pub fn refusal_text(reason: Refusal) -> &'static str {
    match reason {
        Refusal::NotConfigured => "the sectors are not configured; start with a sector config",
        Refusal::StaleVersion => {
            "the sectors have changed since the version given; enter SECTORS and try again"
        }
        Refusal::VersionExhausted => "sector version numbers are exhausted; REPORT TO TECHNICIAN",
        Refusal::TargetTooLong => {
            "the assignment has more lines than there are sectors allowed; REPORT TO TECHNICIAN"
        }
        Refusal::UnknownSector => "a sector is not registered; use a registered sector",
        Refusal::UnknownPosition => "the position is not registered; use a registered position",
        Refusal::SectorAssignedTwice => "a sector is assigned twice; assign each sector once",
        Refusal::SectorUnassigned => "a sector is left without a position; assign every sector",
        Refusal::TooManyFlights => {
            "there are more flights than one change examines; REPORT TO TECHNICIAN"
        }
        Refusal::UnknownFlightSector => {
            "a flight is in a sector that is not registered; REPORT TO TECHNICIAN"
        }
        Refusal::UnknownHandoffSector => {
            "a handoff goes to a sector that is not registered; REPORT TO TECHNICIAN"
        }
        Refusal::UnknownFlightPosition => {
            "a flight is owned by a position that is not registered; REPORT TO TECHNICIAN"
        }
        Refusal::DuplicateFlight => "two flights carry the same number; REPORT TO TECHNICIAN",
        Refusal::OutputTooShort => "the plan does not fit its buffer; REPORT TO TECHNICIAN",
        Refusal::SectorTableFull => "the table of sectors is full; REPORT TO TECHNICIAN",
        Refusal::PositionTableFull => "the table of positions is full; REPORT TO TECHNICIAN",
        Refusal::DuplicateSector => "a sector is registered twice; register each sector once",
        Refusal::DuplicatePosition => "a position is registered twice; register each position once",
        Refusal::IdNotStated => "a name is not stated; give a name",
        Refusal::AlreadyConfigured => "the sectors are already configured",
    }
}

// The names are `oa-relief`'s, read by the sign-in and the relief briefing too.
pub use oa_relief::text::{name_text, parse_name};

/// The first assignment, as the caller wrote it.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectorConfig {
    sha256: [u8; 32],
    sectors: Vec<SectorId>,
    positions: Vec<PositionId>,
    initial: Vec<Assignment>,
    /// The position of the supervisor, in a run started with `--cutover` (not a line of the file,
    /// and not in its digest).
    cutover: Option<u32>,
}

/// Reads a sector config. One line each of `sector NAME`, `position NAME` and `assign SECTOR
/// POSITION` (sectors and positions declared before they are assigned); blank lines and lines
/// starting `#` are skipped. Any other line, a repeated one, a name that is not declared and a
/// file over [`MAX_CONFIG_BYTES`] are refused with the line number.
pub fn parse_config(bytes: &[u8]) -> Result<SectorConfig, String> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "sector config is {} bytes, over the {MAX_CONFIG_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "sector config line {}: not UTF-8; correct the file and start again",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let mut config = SectorConfig {
        sha256: oa_sha256::sha256(bytes),
        sectors: Vec::new(),
        positions: Vec::new(),
        initial: Vec::new(),
        cutover: None,
    };
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fail = |reason: String| format!("sector config line {number}: {reason}");
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        match fields.as_slice() {
            ["sector", name] => {
                let id = parse_name(name).map_err(fail)?;
                if config.sectors.contains(&id) {
                    return Err(fail(format!(
                        "sector {name} is repeated; name each sector once"
                    )));
                }
                if config.sectors.len() >= MAX_SECTORS {
                    return Err(fail(format!(
                        "more than {MAX_SECTORS} sectors; remove sectors"
                    )));
                }
                config.sectors.push(id);
            }
            ["position", name] => {
                let id = parse_name(name).map_err(fail)?;
                if config.positions.contains(&id) {
                    return Err(fail(format!(
                        "position {name} is repeated; name each position once"
                    )));
                }
                if config.positions.len() >= MAX_POSITIONS {
                    return Err(fail(format!(
                        "more than {MAX_POSITIONS} positions; remove positions"
                    )));
                }
                config.positions.push(id);
            }
            ["assign", sector, position] => {
                let s = parse_name(sector).map_err(fail)?;
                let p = parse_name(position).map_err(fail)?;
                if !config.sectors.contains(&s) {
                    return Err(fail(format!(
                        "sector {sector} is not declared; declare it first"
                    )));
                }
                if !config.positions.contains(&p) {
                    return Err(fail(format!(
                        "position {position} is not declared; declare it first"
                    )));
                }
                if config.initial.iter().any(|a| a.sector == s) {
                    return Err(fail(format!(
                        "sector {sector} is assigned twice; assign each sector once"
                    )));
                }
                config.initial.push(Assignment {
                    sector: s,
                    position: p,
                });
            }
            _ => {
                return Err(fail(
                    "not sector NAME, position NAME or assign SECTOR POSITION".into(),
                ))
            }
        }
    }
    if config.sectors.is_empty() {
        return Err("sector config names no sector; add one and start again".into());
    }
    if config.positions.is_empty() {
        return Err("sector config names no position; add one and start again".into());
    }
    Ok(config)
}

/// What the flight table says of a flight's owner.
// A7.2: cold enum, size guard waived; one per flight per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerFact {
    Stated(SectorId),
    /// The source called the owner unknown, or it is not a name the display can draw.
    Doubtful,
    Unstated,
}

/// What the flight table says of a flight's handoff.
// A7.2: cold enum, size guard waived; one per flight per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffFact {
    None,
    /// Offered or accepted, to this sector as the source states it.
    Open {
        to: SectorId,
    },
    Doubtful,
}

/// One held flight as the session reads it: the key, the name its data block shows and its owner
/// and handoff.
// A7.2: cold struct, size guard waived; one per flight per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightFact {
    pub key: FlightKey,
    pub ident: [u8; 8],
    pub owner: OwnerFact,
    pub handoff: HandoffFact,
    /// What a cutover compares with legacy (OA-MIG-505): the callsign alone, the code, the
    /// assigned altitude, and whether every plan of the flight is over.
    pub callsign: [u8; 8],
    pub code: u16,
    pub assigned: oa_flight::Alt,
    pub ended: bool,
}

/// What a command asks for. `version` is the version the controller believes is current.
// A7.2: cold enum, size guard waived; one operator command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectorRequest {
    Move {
        sectors: Vec<SectorId>,
        to: PositionId,
        version: u64,
    },
    Undo {
        version: u64,
    },
    /// This console is `position`: what counts as owned on the scope follows the sectors it holds.
    /// A setting of the picture, not an entry, so it is not audited.
    Scope {
        position: Option<PositionId>,
    },
    /// The digest of the sector config file the run was given. Logged once at the start so a
    /// replay given another file is refused by name. Not an entry and not audited.
    Config {
        sha256: [u8; 32],
    },
    /// The session is a switch-over: every sector is on legacy from here. Logged once at the
    /// start, after the config. Not an entry and not audited.
    Cutover,
    /// The order `CUTOVER` (to this system) or `ROLLBACK` (to legacy) for one sector, and the
    /// differences from legacy the order accepts, by callsign.
    Source {
        sector: SectorId,
        to: Source,
        accept: Vec<[u8; 8]>,
    },
    /// A statement the legacy feed gave, and one it did not (OA-MIG-505). Not entries and not
    /// audited.
    Legacy(legacy::Statement),
    LegacyRefused {
        why: legacy::Why,
        line: u32,
    },
}

/// One command: who, when, what. The time is the session clock at the entry, in nanoseconds.
// A7.2: cold struct, size guard waived; one operator command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectorCommand {
    pub principal: u64,
    pub time_ns: i64,
    pub request: SectorRequest,
}

impl SectorRequest {
    fn op(&self) -> &'static str {
        match self {
            Self::Move { .. } => "move",
            Self::Undo { .. } => "undo",
            Self::Scope { .. } => "scope",
            Self::Config { .. } => "config",
            Self::Cutover => "switchover",
            Self::Source {
                to: Source::OpenAtca,
                ..
            } => "cutover",
            Self::Source {
                to: Source::Legacy, ..
            } => "rollback",
            Self::Legacy(_) | Self::LegacyRefused { .. } => "legacy",
        }
    }
}

/// What a change did for the controllers: the flights counted by what the session did with them,
/// and what the plan says of the ones it was given.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSummary {
    pub held: u32,
    pub given: u32,
    pub outside: u32,
    pub no_owner: u32,
    pub doubtful: u32,
    /// How many flights now belong to each position, ascending by position.
    pub now_belong: Vec<(PositionId, u32)>,
    pub owners_needing_action: u32,
    pub handoffs_retained: u32,
    pub handoffs_needs_action: u32,
    /// The idents of the handoffs needing action, ascending by flight number.
    pub needs_action: Vec<[u8; 8]>,
}

impl ChangeSummary {
    /// The lines for the console: the counts, then each position that gained flights, then what
    /// needs a controller.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "FLIGHTS {} GIVEN {} OUTSIDE {} NO OWNER {} DOUBTFUL {}",
            self.held, self.given, self.outside, self.no_owner, self.doubtful
        )];
        for (position, count) in &self.now_belong {
            lines.push(format!("NOW {} {count}", name_text(position)));
        }
        if self.owners_needing_action > 0 {
            lines.push(format!("OWNER NEEDS ACTION {}", self.owners_needing_action));
        }
        lines.push(format!(
            "HANDOFFS KEPT {} NEED ACTION {}",
            self.handoffs_retained, self.handoffs_needs_action
        ));
        if let Some(text) = idents_text(&self.needs_action) {
            lines.push(format!("NEEDS ACTION {text}"));
        }
        lines
    }
}

/// Up to three idents, then `+n` for the rest; `None` when there are none.
pub fn idents_text(idents: &[[u8; 8]]) -> Option<String> {
    if idents.is_empty() {
        return None;
    }
    let mut text = idents
        .iter()
        .take(IDENTS_SHOWN)
        .map(ident_text)
        .collect::<Vec<_>>()
        .join(" ");
    let more = idents.len().saturating_sub(IDENTS_SHOWN);
    if more > 0 {
        let _ = write!(text, " +{more}");
    }
    Some(text)
}

/// An accepted change or setting.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectorReceipt {
    /// The version after the command.
    pub version: u64,
    /// Sequence of the audit record appended before the command took effect; 0 for a scope
    /// setting, which is not an entry.
    pub audit_sequence: u64,
    pub summary: ChangeSummary,
}

/// A refused command and why.
// A7.2: cold struct, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectorRefusal {
    pub reason: String,
    /// True when an audit record of the refusal was appended.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> SectorRefusal {
    SectorRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// A handoff the last accepted change flagged as needing action.
#[derive(Clone, Copy)]
struct Watch {
    key: FlightKey,
    ident: [u8; 8],
    to: SectorId,
}

/// What a command changes: the library's plan and the handoffs remembered. Copied for the trial.
#[derive(Clone)]
struct SectorState {
    plan: SectorPlan,
    watch: Vec<Watch>,
    /// The sectors on this system, ascending, in a switch-over session; every other sector of it
    /// is on legacy. `None` without a switch-over.
    openatca: Option<Vec<SectorId>>,
}

/// The session's sectors. Present only when the run gave a config.
// A7.2: one per controller room, not a hot record, size guard waived
#[derive(Clone)]
pub struct SectorSession {
    state: SectorState,
    positions: Vec<PositionId>,
    /// The sectors in the order the config declares them, which numbers them.
    declared: Vec<SectorId>,
    scope: Option<PositionId>,
    sha256: [u8; 32],
    supervisor: Option<u32>,
    /// What legacy last said it holds of each sector.
    legacy: legacy::Held,
}

/// The sector a flight's open handoff goes to now, or `None` when it has none or the flight is not
/// in the flight table.
pub type HandoffLookup<'a> = &'a dyn Fn(&FlightKey) -> Option<SectorId>;

impl SectorSession {
    /// A plan on the caller's config, or the first fault in it.
    pub fn new(config: &SectorConfig) -> Result<Box<Self>, String> {
        let mut plan = SectorPlan::new(FIRST_VERSION);
        let fault = |r: Refusal| format!("sector config: {}", refusal_text(r));
        for sector in &config.sectors {
            plan.add_sector(*sector).map_err(fault)?;
        }
        for position in &config.positions {
            plan.add_position(*position).map_err(fault)?;
        }
        plan.configure(&config.initial).map_err(fault)?;
        Ok(Box::new(Self {
            state: SectorState {
                plan,
                watch: Vec::with_capacity(MAX_FLIGHTS),
                openatca: None,
            },
            positions: config.positions.clone(),
            declared: config.sectors.clone(),
            scope: None,
            sha256: config.sha256,
            supervisor: config.cutover,
            legacy: legacy::Held::default(),
        }))
    }

    /// The positions in the order the config declares them.
    pub(crate) fn positions(&self) -> &[PositionId] {
        &self.positions
    }

    /// The sectors in the order the config declares them.
    pub(crate) fn sector_names(&self) -> &[SectorId] {
        &self.declared
    }

    /// The position that holds `sector` now.
    pub(crate) fn holder_of(&self, sector: &SectorId) -> Option<PositionId> {
        self.state.plan.holder_of(sector)
    }

    /// The version the console believes current.
    pub fn version(&self) -> u64 {
        self.state.plan.version()
    }

    /// Whether `position` is registered, as a position that may hold no sector is.
    pub fn has_position(&self, position: &PositionId) -> bool {
        self.positions.contains(position)
    }

    /// The position this console is, when it has said so.
    pub fn scope(&self) -> Option<PositionId> {
        self.scope
    }

    /// The sectors `position` holds now, ascending.
    pub fn held_by(&self, position: &PositionId) -> Vec<SectorId> {
        (0..self.state.plan.sector_count())
            .filter_map(|i| self.state.plan.assignment_at(i))
            .filter(|a| a.position == *position)
            .map(|a| a.sector)
            .collect()
    }

    /// The idents of the handoffs flagged as needing action that are still open.
    pub fn needs_action(&self, lookup: HandoffLookup<'_>) -> Vec<[u8; 8]> {
        self.state
            .watch
            .iter()
            .filter(|w| lookup(&w.key) == Some(w.to))
            .map(|w| w.ident)
            .collect()
    }

    /// The listing: a head with the version, the handoffs needing action, then each sector with
    /// its position.
    pub fn list(&self, lookup: HandoffLookup<'_>) -> (String, Vec<String>) {
        let plan = &self.state.plan;
        let head = format!("SECTORS V{} {}", plan.version(), plan.sector_count());
        let mut lines = Vec::new();
        if let Some(text) = idents_text(&self.needs_action(lookup)) {
            lines.push(format!("NEEDS ACTION {text}"));
        }
        for i in 0..plan.sector_count() {
            if let Some(a) = plan.assignment_at(i) {
                let source = self.source(&a.sector);
                lines.push(format!(
                    "{} {} V{}{}",
                    name_text(&a.sector),
                    name_text(&a.position),
                    plan.version(),
                    source.map_or_else(String::new, |s| format!(" {}", s.text()))
                ));
            }
        }
        (head, lines)
    }

    /// The plan a move or undo would make, on a copy: nothing changes, nothing is counted.
    pub fn plan_of(
        &self,
        request: &SectorRequest,
        facts: &[FlightFact],
    ) -> Result<ChangeSummary, String> {
        // A cutover's plan is what it would be refused for: each flight that differs from legacy,
        // a line each.
        if let SectorRequest::Source {
            sector,
            to: Source::OpenAtca,
            ..
        } = request
        {
            let lines = self.legacy.lines(sector, facts);
            if !lines.is_empty() {
                return Err(lines.join("\n"));
            }
        }
        let mut trial = self.state.clone();
        apply(&mut trial, facts, request, 1, 1).map(|applied| applied.summary)
    }

    /// Sets the position this console is, or clears it. A position that is not registered
    /// clears it too, so a refused setting never leaves another console's sectors marked.
    pub(crate) fn set_scope(&mut self, position: Option<PositionId>) -> Result<(), String> {
        let Some(position) = position else {
            self.scope = None;
            return Ok(());
        };
        if !self.has_position(&position) {
            self.scope = None;
            return Err(format!(
                "{} is not a position in the sector config; use a position the config names",
                name_text(&position)
            ));
        }
        self.scope = Some(position);
        Ok(())
    }

    /// Checks the digest of the config file a log was written under against this session's.
    pub(crate) fn check_config(&self, logged: &[u8; 32]) -> Result<(), String> {
        if *logged == self.sha256 {
            Ok(())
        } else {
            Err(format!(
                "sector config {} is not the one the log was written under, {}; start with the config the log was written under",
                oa_sha256::to_hex(&self.sha256),
                oa_sha256::to_hex(logged)
            ))
        }
    }

    /// The digest of the config file this session runs under.
    pub fn config_sha256(&self) -> [u8; 32] {
        self.sha256
    }
}

/// How one held flight is given to the library, or why it is not.
enum Class {
    Given(FlightRecord),
    Outside,
    NoOwner,
    Doubtful,
}

/// The flights a change is judged on: those given, and the counts of those that are not.
struct Evaluation {
    given: Vec<FlightRecord>,
    held: u32,
    outside: u32,
    no_owner: u32,
    doubtful: u32,
}

fn classify(plan: &SectorPlan, number: u64, fact: &FlightFact) -> Class {
    let owner = match fact.owner {
        OwnerFact::Unstated => return Class::NoOwner,
        OwnerFact::Doubtful => return Class::Doubtful,
        OwnerFact::Stated(owner) => owner,
    };
    if fact.handoff == HandoffFact::Doubtful {
        return Class::Doubtful;
    }
    let Some(holder) = plan.holder_of(&owner) else {
        return Class::Outside;
    };
    let record = |owner_of: Owner| {
        Class::Given(FlightRecord {
            flight: number,
            sector: owner,
            owner: owner_of,
        })
    };
    match fact.handoff {
        HandoffFact::Open { to } => match plan.holder_of(&to) {
            Some(to_holder) => record(Owner::Handoff {
                from: holder,
                to: to_holder,
                to_sector: to,
            }),
            None => Class::Outside,
        },
        HandoffFact::None | HandoffFact::Doubtful => record(Owner::Position(holder)),
    }
}

/// Gives every held flight its class. A flight's number for the library is its place in `facts`.
fn evaluate(plan: &SectorPlan, facts: &[FlightFact]) -> Result<Evaluation, String> {
    if facts.len() > MAX_FLIGHTS {
        return Err(format!(
            "the flight table holds {} flights, over the {MAX_FLIGHTS} a sector change takes; REPORT TO TECHNICIAN",
            facts.len()
        ));
    }
    let mut out = Evaluation {
        given: Vec::with_capacity(facts.len()),
        held: u32::try_from(facts.len()).unwrap_or(u32::MAX),
        outside: 0,
        no_owner: 0,
        doubtful: 0,
    };
    for (number, fact) in facts.iter().enumerate() {
        match classify(plan, u64::try_from(number).unwrap_or(u64::MAX), fact) {
            Class::Given(record) => out.given.push(record),
            Class::Outside => out.outside = out.outside.saturating_add(1),
            Class::NoOwner => out.no_owner = out.no_owner.saturating_add(1),
            Class::Doubtful => out.doubtful = out.doubtful.saturating_add(1),
        }
    }
    Ok(out)
}

/// What an applied change leaves behind.
struct Applied {
    version_before: u64,
    version_after: u64,
    summary: ChangeSummary,
    moved: Vec<oa_sector_plan::SectorMove>,
}

/// The target a request asks for: the current assignment with the named sectors moved, or the
/// assignment before the last change.
fn target_of(plan: &SectorPlan, request: &SectorRequest) -> Result<Vec<Assignment>, String> {
    match request {
        SectorRequest::Cutover
        | SectorRequest::Source { .. }
        | SectorRequest::Legacy(_)
        | SectorRequest::LegacyRefused { .. } => Err("a setting is not a change".into()),
        SectorRequest::Move { sectors, to, .. } => {
            for (i, sector) in sectors.iter().enumerate() {
                if sectors.iter().take(i).any(|earlier| earlier == sector) {
                    return Err(format!(
                        "sector {} is named twice; name each sector once",
                        name_text(sector)
                    ));
                }
                if plan.holder_of(sector).is_none() {
                    return Err(format!(
                        "sector {} is not registered; use a registered sector",
                        name_text(sector)
                    ));
                }
            }
            Ok((0..plan.sector_count())
                .filter_map(|i| plan.assignment_at(i))
                .map(|a| {
                    if sectors.contains(&a.sector) {
                        Assignment {
                            sector: a.sector,
                            position: *to,
                        }
                    } else {
                        a
                    }
                })
                .collect())
        }
        SectorRequest::Undo { .. } => {
            let target: Vec<Assignment> = (0..plan.sector_count())
                .filter_map(|i| plan.previous_assignment_at(i))
                .collect();
            if target.is_empty() {
                Err("there is no earlier assignment to return to".into())
            } else {
                Ok(target)
            }
        }
        SectorRequest::Scope { .. } | SectorRequest::Config { .. } => {
            Err("a setting is not a change".into())
        }
    }
}

/// Applies the request to the state.
fn apply(
    state: &mut SectorState,
    facts: &[FlightFact],
    request: &SectorRequest,
    principal: u64,
    time_ns: u64,
) -> Result<Applied, String> {
    if let SectorRequest::Source { sector, to, .. } = request {
        return source::order(state, *sector, *to);
    }
    let expected_version = match request {
        SectorRequest::Move { version, .. } | SectorRequest::Undo { version } => *version,
        SectorRequest::Scope { .. }
        | SectorRequest::Config { .. }
        | SectorRequest::Cutover
        | SectorRequest::Source { .. }
        | SectorRequest::Legacy(_)
        | SectorRequest::LegacyRefused { .. } => return Err("a setting is not a change".into()),
    };
    let target = target_of(&state.plan, request)?;
    let eval = evaluate(&state.plan, facts)?;
    let mut items = vec![PlanItem::BLANK; eval.given.len()];
    let applied = state
        .plan
        .change(
            &Change {
                target: &target,
                expected_version,
                principal,
                time_ns,
            },
            &eval.given,
            &mut items,
        )
        .map_err(|r| refusal_text(r).to_owned())?;
    let mut summary = ChangeSummary {
        held: eval.held,
        given: u32::try_from(eval.given.len()).unwrap_or(u32::MAX),
        outside: eval.outside,
        no_owner: eval.no_owner,
        doubtful: eval.doubtful,
        owners_needing_action: applied.audit.owners_needing_action,
        handoffs_retained: applied.audit.handoffs_retained,
        handoffs_needs_action: applied.audit.handoffs_needs_action,
        ..ChangeSummary::default()
    };
    let mut watch = Vec::new();
    for item in items.iter().take(applied.plan_len) {
        match item {
            PlanItem::Transfer { to, .. } => {
                match summary.now_belong.binary_search_by_key(to, |e| e.0) {
                    Ok(at) => {
                        if let Some(entry) = summary.now_belong.get_mut(at) {
                            entry.1 = entry.1.saturating_add(1);
                        }
                    }
                    Err(at) => summary.now_belong.insert(at, (*to, 1)),
                }
            }
            PlanItem::Handoff {
                flight,
                flag: HandoffFlag::NeedsAction,
                ..
            } => {
                let fact = usize::try_from(*flight).ok().and_then(|n| facts.get(n));
                if let Some(fact) = fact {
                    summary.needs_action.push(fact.ident);
                    if let HandoffFact::Open { to } = fact.handoff {
                        watch.push(Watch {
                            key: fact.key,
                            ident: fact.ident,
                            to,
                        });
                    }
                }
            }
            PlanItem::OwnerNeedsAction { .. } | PlanItem::Handoff { .. } => {}
        }
    }
    state.watch = watch;
    Ok(Applied {
        version_before: applied.audit.version_before,
        version_after: applied.audit.version_after,
        moved: applied
            .audit
            .moved
            .iter()
            .take(applied.audit.moved_len)
            .copied()
            .collect(),
        summary,
    })
}

fn audit_event(
    role: oa_audit_core::Role,
    cmd: &SectorCommand,
    time_ns: u64,
    outcome: Result<&Applied, &str>,
) -> Result<Event, String> {
    let mut details = String::from("SECTOR-V1\n");
    let _ = write!(
        details,
        "op\t{}\nprincipal\t{}\n",
        cmd.request.op(),
        cmd.principal
    );
    match &cmd.request {
        SectorRequest::Move {
            sectors,
            to,
            version,
        } => {
            let names: Vec<String> = sectors.iter().map(name_text).collect();
            let _ = write!(
                details,
                "version\t{version}\nto\t{}\nsectors\t{}\n",
                name_text(to),
                names.join(",")
            );
        }
        SectorRequest::Undo { version } => {
            let _ = writeln!(details, "version\t{version}");
        }
        SectorRequest::Source { sector, accept, .. } => {
            let _ = writeln!(details, "sector\t{}", name_text(sector));
            if !accept.is_empty() {
                let names: Vec<String> = accept.iter().map(name_text).collect();
                let _ = writeln!(details, "accept\t{}", names.join(","));
            }
        }
        SectorRequest::Scope { .. }
        | SectorRequest::Config { .. }
        | SectorRequest::Cutover
        | SectorRequest::Legacy(_)
        | SectorRequest::LegacyRefused { .. } => {}
    }
    match outcome {
        Ok(applied) => {
            let s = &applied.summary;
            let _ = write!(
                details,
                "result\taccepted\nversion_before\t{}\nversion_after\t{}\nflights\t{}\ngiven\t{}\n\
                 outside\t{}\nno_owner\t{}\ndoubtful\t{}\nhandoffs_needs_action\t{}\n",
                applied.version_before,
                applied.version_after,
                s.held,
                s.given,
                s.outside,
                s.no_owner,
                s.doubtful,
                s.handoffs_needs_action
            );
            for moved in &applied.moved {
                let _ = writeln!(
                    details,
                    "moved\t{}\t{}\t{}",
                    name_text(&moved.sector),
                    name_text(&moved.from),
                    name_text(&moved.to)
                );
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
    let (target, target_len) = oa_audit_core::target(b"SECTORS")
        .map_err(|error| format!("sector audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("sector audit details: {error:?}"))?;
    let event = Event {
        principal: cmd.principal,
        role,
        action: cmd.request.action(),
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("sector audit event: {error:?}"))?;
    Ok(event)
}

/// Runs one move or undo. `clock_ns` is the session clock (a command may not be dated before it).
/// The refusals in order: no chain (the caller's); principal or time not positive; principal not
/// allowed; time in a sealed window (these are not audited, for there is no role to record or no
/// chain to record on); then, each audited as refused, no config given, a time before the session
/// clock, and the library's own and this module's (a repeated or unknown sector, too many flights).
pub(crate) fn run(
    session: &mut Option<Box<SectorSession>>,
    clock_ns: Option<i64>,
    facts: &[FlightFact],
    audit: &mut AlertControlAudit,
    cmd: &SectorCommand,
    lost: &mut u64,
) -> Result<SectorReceipt, SectorRefusal> {
    let mut sink = crate::entry_held::Sink::direct();
    let ran = run_with(session, clock_ns, facts, audit, cmd, &mut sink);
    *lost = lost.saturating_add(sink.lost());
    match ran {
        Ok(Pass::Done(receipt)) => Ok(receipt),
        Ok(Pass::Queued) => Err(refuse(crate::entry_held::DIRECT_QUEUED)),
        Err(refusal) => Err(refusal),
    }
}

/// [`run`] with the command's records going where `sink` says: on the chain now, or queued with
/// the command waiting (pass 1), or compared with the record admitted (pass 2).
pub(crate) fn run_with(
    session: &mut Option<Box<SectorSession>>,
    clock_ns: Option<i64>,
    facts: &[FlightFact],
    audit: &mut AlertControlAudit,
    cmd: &SectorCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<SectorReceipt>, SectorRefusal> {
    if cmd.principal == 0 || cmd.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    let action = cmd.request.action();
    let role = oa_audit_core::authorize_principal(&audit.registry, cmd.principal, action).map_err(
        |error| {
            refuse(format!(
                "sector principal refused: {error:?}; REPORT TO TECHNICIAN"
            ))
        },
    )?;
    let time_ns = u64::try_from(cmd.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(cmd.time_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let tried = match session.as_deref() {
        None => Err(NOT_CONFIGURED.to_owned()),
        Some(_)
            if !sink.skips_clock()
                && !cmd.request.is_rollback()
                && clock_ns.is_some_and(|clock| cmd.time_ns < clock) =>
        {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        Some(live) => {
            let mut trial = live.state.clone();
            let applied = match live.stands_against(&cmd.request, facts, cmd.time_ns) {
                Some(reason) => Err(reason),
                None => apply(&mut trial, facts, &cmd.request, cmd.principal, time_ns),
            };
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
    // 1) leaves the plan as it is.
    let landing = match &outcome {
        Ok(_) => sink.land(audit, event, |reason| {
            audit_event(role, cmd, time_ns, Err(reason)).ok()
        }),
        Err(_) => match sink.append(audit, event, Record::Refusal) {
            Append::Recorded { .. } | Append::Queued => Landing::Queued,
            Append::Failed(error) => Landing::Failed(error),
        },
    };
    // A rollback takes effect with no record rather than not at all.
    let landing = match landing {
        Landing::Failed(_) if cmd.request.is_rollback() && outcome.is_ok() => Landing::Lost,
        other => other,
    };
    let audit_sequence = match landing {
        Landing::Recorded(sequence) => sequence,
        Landing::Waiting => return Ok(Pass::Queued),
        Landing::Queued => AUDIT_QUEUED,
        Landing::Lost => AUDIT_NOT_RECORDED,
        Landing::Refused { reason, audited } => return Err(SectorRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(_) => refuse(format!(
                    "sector audit append: {error:?}; REPORT TO TECHNICIAN"
                )),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    // A refusal is counted in the plan the library keeps; the count stays with the copy.
    if let (Some(live), Some(trial)) = (session.as_deref_mut(), trial) {
        live.state = trial;
    }
    match outcome {
        Ok(applied) => Ok(Pass::Done(SectorReceipt {
            version: applied.version_after,
            audit_sequence,
            summary: applied.summary,
        })),
        Err(reason) => Err(SectorRefusal {
            reason,
            audited: true,
        }),
    }
}

/// The refusal record of a held command that is refused before or after it took effect, from the
/// command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    cmd: &SectorCommand,
    reason: &str,
) -> Option<Event> {
    let action = cmd.request.action();
    let role = oa_audit_core::authorize_principal(&audit.registry, cmd.principal, action).ok()?;
    let time_ns = u64::try_from(cmd.time_ns).ok()?;
    audit_event(role, cmd, time_ns, Err(reason)).ok()
}

#[cfg(test)]
mod seventh_tests;
