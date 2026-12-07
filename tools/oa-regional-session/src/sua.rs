//! Special use airspace status (shell, OA-DSP-136, OA-DSP-136): each area the run carries is
//! active, inactive or unknown, a controller sets it with `SUA id ACTIVE` or `SUA id INACTIVE`,
//! and the scope draws the outline of every active area.
//!
//! * The areas are the restricted, prohibited, warning, alert, MOA and other special use volumes
//!   of the airspace model the run was given. That model reads them from the FAA CIFP (ARINC 424
//!   section UR), so its areas carry the time code of column 27 (`C` continuous, blank
//!   part-time) and no times of day. The schedule of a part-time area is not in the CIFP and the
//!   NASR CSV holds no special use airspace, so a part-time area starts unknown and stays so
//!   until a controller sets it. A continuous area starts active.
//! * An area is named as the pilot writes it: the type letter, a hyphen and the designation
//!   (`R-3401A`, `M-BOARDMAN`, `A-680`). The volumes of one designation share one status.
//! * The area file is what turns the feature on. Without it nothing is drawn, nothing is
//!   reserved and no frame byte changes. The file is plain text, at most [`MAX_FILE_BYTES`]:
//!   `ALL` carries every area of the model, an area's name carries that area, and a status word
//!   after the name starts it as that status in place of the one its time code gives. `#` starts
//!   a comment. The file's SHA-256 is logged, so a replay given another file is refused.
//! * Every command, taken or refused, is one `SUA-V1` record on the entry chain, appended before
//!   the status changes; a command whose record cannot be appended changes nothing. An area the
//!   run does not carry is refused and the refusal is recorded. The command is replayed from the
//!   log and must reach the same status as the log says.
//! * The outline colour is the display's own (`oa_display::core::sua_outline`): the colour
//!   standard names special use airspace as something colour may segment and reserves none for it.
//! * An area's status is the controller's record of it, not a fact the system checks: nothing
//!   here tells a pilot or another system that an area is active, and no safety net reads it.

use crate::alert_control::AlertControlAudit;
use crate::holds::clean;
use oa_airspace::core::model::{boundary_source, str_or_empty, stratum, time_code, Model};
use oa_audit_core::{Action, Event};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The most bytes an area file may hold.
pub const MAX_FILE_BYTES: usize = 4096;

/// The most bytes of an area name: the type letter, a hyphen and the designation.
pub const MAX_ID: usize = 16;

/// An area name, zero padded.
pub type SuaId = [u8; MAX_ID];

/// Whether an area is in use.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuaStatus {
    Active,
    Inactive,
    Unknown,
}

impl SuaStatus {
    /// The word the console and the audit record use.
    pub fn word(self) -> &'static str {
        match self {
            SuaStatus::Active => "ACTIVE",
            SuaStatus::Inactive => "INACTIVE",
            SuaStatus::Unknown => "UNKNOWN",
        }
    }

    /// The byte the log holds.
    pub fn code(self) -> u8 {
        match self {
            SuaStatus::Active => 0,
            SuaStatus::Inactive => 1,
            SuaStatus::Unknown => 2,
        }
    }

    /// The status a log byte stands for.
    pub fn from_code(code: u8) -> Option<SuaStatus> {
        match code {
            0 => Some(SuaStatus::Active),
            1 => Some(SuaStatus::Inactive),
            2 => Some(SuaStatus::Unknown),
            _ => None,
        }
    }

    fn from_word(word: &str) -> Option<SuaStatus> {
        match word {
            "ACTIVE" => Some(SuaStatus::Active),
            "INACTIVE" => Some(SuaStatus::Inactive),
            "UNKNOWN" => Some(SuaStatus::Unknown),
            _ => None,
        }
    }
}

/// The text of an area name, up to the first zero.
pub fn id_text(id: &SuaId) -> String {
    let end = id.iter().position(|b| *b == 0).unwrap_or(id.len());
    clean(
        &String::from_utf8_lossy(id.get(..end).unwrap_or(&[])),
        MAX_ID,
    )
}

/// An area name as typed: a type letter (`R`, `P`, `W`, `A`, `M` or `U`), a hyphen and one to
/// [`MAX_ID`] minus 2 capital letters, digits or hyphens.
pub fn parse_id(text: &str) -> Result<SuaId, String> {
    let bytes = text.as_bytes();
    let ok = bytes.len() >= 3
        && bytes.len() <= MAX_ID
        && matches!(bytes.first(), Some(b'R' | b'P' | b'W' | b'A' | b'M' | b'U'))
        && bytes.get(1) == Some(&b'-')
        && bytes
            .iter()
            .skip(2)
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'-');
    if !ok {
        return Err(format!(
            "{} is not an area name: a type letter R, P, W, A, M or U, a hyphen and the designation",
            clean(text, 18)
        ));
    }
    let mut id = [0u8; MAX_ID];
    for (slot, byte) in id.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(id)
}

/// One area: its volumes' outlines, as positions in 1e-7 degrees, and its status.
// A7.2: cold struct, size guard waived; one per area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuaArea {
    pub id: SuaId,
    pub name: String,
    /// The status its time code gives: continuous is active, anything else is unknown.
    pub start: SuaStatus,
    pub status: SuaStatus,
    /// The status was set, by the file or by a command, and is the controller's record; without it
    /// the area's volumes keep the schedule their own time codes give.
    pub explicit: bool,
    /// One closed outline for each volume that has a complete shape.
    pub rings: Vec<Vec<(i32, i32)>>,
    /// Volumes of the designation left out: no complete outline.
    pub volumes_left_out: u32,
}

/// The areas of a run and what the controllers have set.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuaSet {
    areas: Vec<SuaArea>,
}

/// An area file, checked.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaConfig {
    sha256: [u8; 32],
    len: u16,
    text: [u8; MAX_FILE_BYTES],
}

/// What a line of the file asks for.
enum Entry {
    All,
    Area(SuaId, Option<SuaStatus>),
}

impl SuaConfig {
    /// SHA-256 of the file's bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    fn entries(&self) -> Result<Vec<Entry>, String> {
        let text = self
            .text
            .get(..usize::from(self.len))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or("SUA file text is not held")?;
        parse_entries(text)
    }
}

fn parse_entries(text: &str) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let n = n.saturating_add(1);
        let line = line.split('#').next().unwrap_or("");
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        match fields.as_slice() {
            [] => {}
            ["ALL"] => out.push(Entry::All),
            [id] | [id, _] => {
                let id = parse_id(id).map_err(|e| format!("SUA file line {n}: {e}"))?;
                let status = match fields.get(1) {
                    Some(word) => Some(SuaStatus::from_word(word).ok_or_else(|| {
                        format!(
                            "SUA file line {n}: {} is not ACTIVE, INACTIVE or UNKNOWN",
                            clean(word, 12)
                        )
                    })?),
                    None => None,
                };
                out.push(Entry::Area(id, status));
            }
            _ => {
                return Err(format!(
                    "SUA file line {n} is not blank, a # comment, ALL or AREA [STATUS]"
                ))
            }
        }
    }
    if out.is_empty() {
        return Err(
            "SUA file names no area and does not say ALL; name an area or say ALL".to_owned(),
        );
    }
    Ok(out)
}

/// Checks the file's bytes: bounded, text, and at least one line that carries an area.
pub fn parse_file(bytes: &[u8]) -> Result<SuaConfig, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "SUA file is {} bytes, over the {MAX_FILE_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "SUA file line {} is not UTF-8; correct the file and start again",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    parse_entries(text)?;
    let mut held = [0u8; MAX_FILE_BYTES];
    for (slot, byte) in held.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(SuaConfig {
        sha256: oa_sha256::sha256(bytes),
        len: u16::try_from(bytes.len()).map_err(|_| "SUA file length")?,
        text: held,
    })
}

/// The line the run's settings carry for the file; none without one.
pub fn settings_text(config: Option<&SuaConfig>) -> String {
    config.map_or_else(String::new, |c| {
        format!("sua_file_sha256\t{}\n", oa_sha256::to_hex(&c.sha256))
    })
}

/// The type letter of a special use stratum.
fn type_letter(s: u8) -> Option<u8> {
    Some(match s {
        stratum::SUA_RESTRICTED => b'R',
        stratum::SUA_MOA => b'M',
        stratum::SUA_WARNING => b'W',
        stratum::SUA_ALERT => b'A',
        stratum::SUA_PROHIBITED => b'P',
        stratum::SUA_OTHER => b'U',
        _ => return None,
    })
}

/// The area name of a model boundary row, when its designation can be one.
pub(crate) fn model_id(model: &Model, row: usize) -> Option<SuaId> {
    let b = &model.boundaries;
    let letter = type_letter(*b.stratum.get(row)?)?;
    let designation = str_or_empty(&model.strings, *b.facility.get(row)?);
    let mut text = String::new();
    text.push(char::from(letter));
    text.push('-');
    for c in designation.chars() {
        text.push(if c.is_ascii_whitespace() { '-' } else { c });
    }
    parse_id(&text).ok()
}

impl SuaSet {
    /// The areas the file carries, read from the model's special use volumes. A named area the
    /// model lacks refuses the start, naming it.
    pub fn build(model: &Model, config: &SuaConfig) -> Result<SuaSet, String> {
        let entries = config.entries()?;
        let mut found: BTreeMap<SuaId, SuaArea> = BTreeMap::new();
        for row in 0..model.boundaries.source.len() {
            if model.boundaries.source.get(row) != Some(&boundary_source::CIFP_UR) {
                continue;
            }
            let Some(id) = model_id(model, row) else {
                continue;
            };
            let start = match model.boundaries.time_code.get(row) {
                Some(&time_code::CONTINUOUS) => SuaStatus::Active,
                _ => SuaStatus::Unknown,
            };
            let area = found.entry(id).or_insert_with(|| SuaArea {
                id,
                name: model
                    .boundaries
                    .name
                    .get(row)
                    .map(|ix| clean(str_or_empty(&model.strings, *ix), 40))
                    .unwrap_or_default(),
                start,
                status: start,
                explicit: false,
                rings: Vec::new(),
                volumes_left_out: 0,
            });
            match oa_airspace::core::geom::boundary_area(model, row) {
                Ok(shape) => {
                    let ring = shape.rings.first().map(|ring| {
                        ring.iter()
                            .filter_map(|p| {
                                Some((
                                    oa_airspace::core::geom::deg_to_e7(p.lat())?,
                                    oa_airspace::core::geom::deg_to_e7(p.lon())?,
                                ))
                            })
                            .collect::<Vec<_>>()
                    });
                    match ring {
                        Some(ring) if ring.len() >= 3 => area.rings.push(ring),
                        _ => area.volumes_left_out = area.volumes_left_out.saturating_add(1),
                    }
                }
                Err(_) => area.volumes_left_out = area.volumes_left_out.saturating_add(1),
            }
        }
        let mut carried: BTreeMap<SuaId, SuaArea> = BTreeMap::new();
        for entry in entries {
            match entry {
                Entry::All => {
                    for (id, area) in &found {
                        carried.entry(*id).or_insert_with(|| area.clone());
                    }
                }
                Entry::Area(id, status) => {
                    let mut area = found.get(&id).cloned().ok_or_else(|| {
                        format!(
                            "SUA file names {}, which the airspace model lacks; remove the area from the file",
                            id_text(&id)
                        )
                    })?;
                    if let Some(status) = status {
                        area.status = status;
                        area.explicit = true;
                    }
                    carried.insert(id, area);
                }
            }
        }
        Ok(SuaSet {
            areas: carried.into_values().collect(),
        })
    }

    /// A set of these areas, in name order.
    #[cfg(test)]
    pub(crate) fn from_areas(mut areas: Vec<SuaArea>) -> SuaSet {
        areas.sort_by_key(|a| a.id);
        SuaSet { areas }
    }

    /// The areas, in name order.
    pub fn areas(&self) -> &[SuaArea] {
        &self.areas
    }

    /// The area of this name.
    pub fn find(&self, id: &SuaId) -> Option<&SuaArea> {
        self.areas
            .binary_search_by(|a| a.id.cmp(id))
            .ok()
            .and_then(|i| self.areas.get(i))
    }

    /// Sets an area's status; its status before, or why not.
    pub fn set(&mut self, id: &SuaId, status: SuaStatus) -> Result<SuaStatus, String> {
        let area = self
            .areas
            .binary_search_by(|a| a.id.cmp(id))
            .ok()
            .and_then(|i| self.areas.get_mut(i))
            .ok_or_else(|| format!("{} is not an area this run carries", id_text(id)))?;
        let before = area.status;
        area.status = status;
        area.explicit = true;
        Ok(before)
    }

    /// Outlines and positions in all, for the display list reservation.
    pub fn totals(&self) -> (usize, usize) {
        let rings = self.areas.iter().flat_map(|a| &a.rings);
        (rings.clone().count(), rings.map(Vec::len).sum())
    }

    /// The outline of every ring of every active area.
    pub fn active_rings(&self) -> impl Iterator<Item = &[(i32, i32)]> {
        self.areas
            .iter()
            .filter(|a| a.status == SuaStatus::Active)
            .flat_map(|a| a.rings.iter().map(Vec::as_slice))
    }

    /// The count of areas in each status: active, inactive, unknown.
    pub fn counts(&self) -> (u32, u32, u32) {
        let mut c = (0u32, 0u32, 0u32);
        for a in &self.areas {
            match a.status {
                SuaStatus::Active => c.0 = c.0.saturating_add(1),
                SuaStatus::Inactive => c.1 = c.1.saturating_add(1),
                SuaStatus::Unknown => c.2 = c.2.saturating_add(1),
            }
        }
        c
    }
}

/// What a command asks for: an area set to a status.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaRequest {
    pub id: SuaId,
    pub status: SuaStatus,
}

/// A command with who gave it and when.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaCommand {
    /// The position the console acts for (unit 1 or 2).
    pub principal: u64,
    pub time_ns: i64,
    pub request: SuaRequest,
}

/// A command taken, and the audit record that holds it.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaReceipt {
    pub audit_sequence: u64,
    pub id: SuaId,
    pub before: SuaStatus,
    pub after: SuaStatus,
    /// Volumes of the area the conflict probe holds.
    pub volumes_probed: u32,
    /// Volumes of the area the probe does not hold: no complete outline, or over its capacity.
    pub volumes_left_out: u32,
    /// Volumes the probe holds that no area name reaches, so no status applies to them (the whole
    /// run's count).
    pub volumes_without_area: u32,
    /// The status is inactive and a volume of the area is continuous by its source.
    pub overrides_source: bool,
}

/// A command refused and why.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuaRefusal {
    pub reason: String,
    /// Whether the refusal is on the entry chain.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> SuaRefusal {
    SuaRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// What the console says of a taken command.
pub fn receipt_line(unit: u32, receipt: &SuaReceipt) -> String {
    let mut line = format!(
        "SUA UNIT {unit} {} {} (WAS {}) AUDIT {}",
        id_text(&receipt.id),
        receipt.after.word(),
        receipt.before.word(),
        receipt.audit_sequence
    );
    if receipt.volumes_left_out > 0 {
        let _ = write!(
            line,
            " NO OUTLINE {} PROBED {}",
            receipt.volumes_left_out, receipt.volumes_probed
        );
    }
    if receipt.volumes_without_area > 0 {
        let _ = write!(line, " NO AREA {}", receipt.volumes_without_area);
    }
    if receipt.overrides_source {
        line.push_str(" (OVERRIDES SOURCE)");
    }
    line
}

fn audit_event(
    cmd: &SuaCommand,
    time_ns: u64,
    role: oa_audit_core::Role,
    outcome: Result<SuaStatus, &str>,
) -> Result<Event, String> {
    let id = id_text(&cmd.request.id);
    let mut details = String::from("SUA-V1\n");
    let _ = write!(
        details,
        "unit\t{}\narea\t{id}\nrequest\t{}\n",
        cmd.principal,
        cmd.request.status.word()
    );
    match outcome {
        Ok(before) => {
            let _ = write!(details, "result\taccepted\nbefore\t{}\n", before.word());
        }
        Err(reason) => {
            let _ = write!(
                details,
                "result\trefused\nrefusal\t{}\n",
                clean(reason, 160)
            );
        }
    }
    let target_text = format!("SUA unit={} {id}", cmd.principal);
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("SUA audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("SUA audit details: {error:?}"))?;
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
    oa_audit_core::validate_event(&event).map_err(|error| format!("SUA audit event: {error:?}"))?;
    Ok(event)
}

/// Takes one command on the entry chain. `outcome` is the area's status now, or the reason the
/// command cannot be taken (the run carries no such area), worked out by the caller; `clock_ns` is
/// the session clock. Refusals in order: the principal or time not positive, not a local unit, not
/// allowed, or in a sealed window (none audited: there is no role to record); then, each audited as
/// refused, a time before the session clock and `outcome`'s own. The record is appended first;
/// only when it is on the chain is the receipt returned, for the caller to apply.
pub(crate) fn run(
    outcome: Result<SuaStatus, String>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &SuaCommand,
) -> Result<SuaReceipt, SuaRefusal> {
    if cmd.principal == 0 || cmd.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    if !(1..=2).contains(&cmd.principal) {
        return Err(refuse("the position must be unit 1 or 2"));
    }
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .map_err(|error| {
                refuse(format!(
                    "SUA principal refused: {error:?}; REPORT TO TECHNICIAN"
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
        Ok(_) if clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN".to_owned())
        }
        other => other,
    };
    let event = audit_event(
        cmd,
        time_ns,
        role,
        outcome.as_ref().map_err(String::as_str).copied(),
    )
    .map_err(refuse)?;
    match crate::entry_audit::append_receipt(&audit.audit_log, audit.checkpoint, event) {
        Ok((checkpoint, receipt)) => {
            audit.checkpoint = checkpoint;
            match outcome {
                Ok(before) => Ok(SuaReceipt {
                    audit_sequence: receipt.sequence(),
                    id: cmd.request.id,
                    before,
                    after: cmd.request.status,
                    volumes_probed: 0,
                    volumes_left_out: 0,
                    volumes_without_area: 0,
                    overrides_source: false,
                }),
                Err(reason) => Err(SuaRefusal {
                    reason,
                    audited: true,
                }),
            }
        }
        Err(error) => Err(match outcome {
            // The record is not on the chain, so the command does not take effect.
            Ok(_) => refuse(format!("SUA audit append: {error:?}; REPORT TO TECHNICIAN")),
            Err(reason) => refuse(format!(
                "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
            )),
        }),
    }
}

/// A console SUA action.
// A7.2: cold struct, size guard waived; one per console row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaAction {
    pub request: SuaRequest,
}

/// Reads `SUA id ACTIVE` and `SUA id INACTIVE`; `None` when the first word is not `SUA`. An area
/// the run does not carry is not a parse error: it is refused, and audited, when taken.
pub fn parse_sua(fields: &[&str]) -> Option<Result<SuaAction, String>> {
    if fields.first() != Some(&"SUA") {
        return None;
    }
    Some(match fields {
        ["SUA", id, word @ ("ACTIVE" | "INACTIVE")] => parse_id(id).map(|id| SuaAction {
            request: SuaRequest {
                id,
                status: if *word == "ACTIVE" {
                    SuaStatus::Active
                } else {
                    SuaStatus::Inactive
                },
            },
        }),
        _ => Err("SUA area ACTIVE or SUA area INACTIVE".to_owned()),
    })
}
