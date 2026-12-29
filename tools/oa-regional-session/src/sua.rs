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
//! * A part-time area's schedule is not in the CIFP, so the file may give one: `AREA SCHEDULE
//!   HHMM-HHMM` is a daily window in UTC (it may cross midnight). A scheduled area the controller
//!   has not set is active inside its window and inactive outside it. A controller's INACTIVE
//!   expires at the next change of the schedule (the end of the window it was given in), and the
//!   area returns to the state its schedule gives. `EXPIRE <minutes>` gives every INACTIVE one more
//!   limit and the earlier of the two wins. An area with neither a schedule nor `EXPIRE` never
//!   expires, and the start says so, one line for each part-time area. The times are the file's
//!   own: nothing here knows when an area is really in use.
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

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::holds::clean;
use crate::notam_sua::widest;
use crate::state_column::{option_decode, option_encode};
use oa_airspace::core::model::{
    bit_get, boundary_source, str_or_empty, stratum, time_code, Model, ALT_NONE, ALT_UNKNOWN,
};
use oa_audit_core::{Action, Event};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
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
    // A temporary flight restriction's: `T0123/30`, its notice's number (OA-DSP-207).
    let restriction = matches!(bytes, [b'T', a, b, c, d, b'/', e, f]
        if [a, b, c, d, e, f].iter().all(|x| x.is_ascii_digit()));
    if !ok && !restriction {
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
    /// A temporary flight restriction's floor and ceiling (OA-DSP-207); `None` for a model area.
    pub limits: Option<crate::notam_shape::Limits>,
    /// Volumes of the designation left out: no complete outline.
    pub volumes_left_out: u32,
    /// The daily window, in minutes after UTC midnight, from the file: from (inclusive) to
    /// (exclusive), crossing midnight when the second is the smaller.
    pub schedule: Option<(u16, u16)>,
    /// The status is the one the schedule gives, not a controller's or the file's own.
    pub from_schedule: bool,
    /// A controller's INACTIVE and when it expires, in recorded nanoseconds; the unit that set it.
    pub hold: Option<SuaHold>,
}

/// A controller's INACTIVE that is to expire.
// A7.2: cold struct, size guard waived; one per held area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaHold {
    pub until_ns: i64,
    pub principal: u64,
}

/// An INACTIVE that expired: the area is back to the state its schedule gives, or unknown.
// A7.2: cold struct, size guard waived; one per expiry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaExpiry {
    pub id: SuaId,
    pub principal: u64,
    pub time_ns: i64,
    pub after: SuaStatus,
}

/// The areas of a run and what the controllers have set.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuaSet {
    pub(crate) areas: Vec<SuaArea>,
    /// The file's `EXPIRE`, in minutes.
    expire_minutes: Option<u32>,
    /// The NOTAM notices taken while the run goes, and the folder they come from.
    pub(crate) notam: crate::notam_sua::Book,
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
    Schedule(SuaId, (u16, u16)),
    Expire(u32),
    NotamDir(std::path::PathBuf),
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
            ["EXPIRE", minutes] => {
                let minutes = minutes
                    .parse::<u32>()
                    .ok()
                    .filter(|m| (1..=MAX_EXPIRE_MINUTES).contains(m))
                    .ok_or_else(|| {
                        format!(
                            "SUA file line {n}: EXPIRE is a whole number of minutes from 1 to {MAX_EXPIRE_MINUTES}"
                        )
                    })?;
                if out.iter().any(|e| matches!(e, Entry::Expire(_))) {
                    return Err(format!("SUA file line {n}: EXPIRE is given twice"));
                }
                out.push(Entry::Expire(minutes));
            }
            ["NOTAM-DIR", dir] => {
                let dir = std::path::PathBuf::from(dir);
                if !dir.is_absolute() || out.iter().any(|e| matches!(e, Entry::NotamDir(_))) {
                    return Err(format!(
                        "SUA file line {n}: NOTAM-DIR is one folder, given from the root"
                    ));
                }
                out.push(Entry::NotamDir(dir));
            }
            [id, "SCHEDULE", window] => {
                let id = parse_id(id).map_err(|e| format!("SUA file line {n}: {e}"))?;
                let window = parse_window(window).ok_or_else(|| {
                    format!(
                        "SUA file line {n}: SCHEDULE is HHMM-HHMM in UTC, two different times from 0000 to 2359"
                    )
                })?;
                out.push(Entry::Schedule(id, window));
            }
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
    if !out
        .iter()
        .any(|e| matches!(e, Entry::All | Entry::Area(..) | Entry::Schedule(..)))
    {
        return Err(
            "SUA file names no area and does not say ALL; name an area or say ALL".to_owned(),
        );
    }
    Ok(out)
}

/// The longest `EXPIRE`: one week.
const MAX_EXPIRE_MINUTES: u32 = 10_080;

const MINUTES_PER_DAY: u16 = 1440;

/// `HHMM-HHMM` as minutes after midnight; the two must differ.
fn parse_window(text: &str) -> Option<(u16, u16)> {
    let (from, to) = text.split_once('-')?;
    let minutes = |t: &str| -> Option<u16> {
        if t.len() != 4 || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (h, m) = (
            t.get(..2)?.parse::<u16>().ok()?,
            t.get(2..)?.parse::<u16>().ok()?,
        );
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = (minutes(from)?, minutes(to)?);
    (from != to).then_some((from, to))
}

const NS_PER_MINUTE: i64 = 60_000_000_000;

/// Minutes after UTC midnight at `time_ns` (recorded nanoseconds since the epoch).
fn minute_of_day(time_ns: i64) -> u16 {
    let minutes = time_ns
        .div_euclid(NS_PER_MINUTE)
        .rem_euclid(i64::from(MINUTES_PER_DAY));
    u16::try_from(minutes).unwrap_or(0)
}

/// Whether the window holds the minute.
fn in_window(window: (u16, u16), minute: u16) -> bool {
    let (from, to) = window;
    if from < to {
        (from..to).contains(&minute)
    } else {
        minute >= from || minute < to
    }
}

/// The time of the next change of the window's state after `time_ns`: its end while inside, its
/// start while outside.
fn next_change_ns(window: (u16, u16), time_ns: i64) -> i64 {
    let minute = minute_of_day(time_ns);
    let target = if in_window(window, minute) {
        window.1
    } else {
        window.0
    };
    let ahead = (i64::from(target) - i64::from(minute)).rem_euclid(i64::from(MINUTES_PER_DAY));
    let ahead = if ahead == 0 {
        i64::from(MINUTES_PER_DAY)
    } else {
        ahead
    };
    // To the start of the minute `target`: whole minutes ahead of this minute's start.
    time_ns
        .div_euclid(NS_PER_MINUTE)
        .saturating_add(ahead)
        .saturating_mul(NS_PER_MINUTE)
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
        let mut limits = BTreeMap::new();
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
                limits: None,
                volumes_left_out: 0,
                schedule: None,
                from_schedule: false,
                hold: None,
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
            let b = &model.boundaries;
            let limit = |ft: &[i32], agl| {
                let ft = ft.get(row).copied().filter(|&ft| ft != ALT_NONE);
                (ft.unwrap_or(ALT_UNKNOWN), bit_get(agl, row))
            };
            let own = (
                limit(&b.floor_ft, &b.floor_agl),
                limit(&b.ceiling_ft, &b.ceiling_agl),
            );
            let wider = limits.get(&id).map_or(own, |&held| widest(held, own));
            limits.insert(id, wider);
        }
        let mut carried: BTreeMap<SuaId, SuaArea> = BTreeMap::new();
        let mut expire_minutes = None;
        let mut notam = crate::notam_sua::Book::of(limits);
        notam.local = crate::notam_sua::local(model);
        notam.fixes = crate::notam_sua::navaids(model);
        for entry in entries {
            match entry {
                Entry::NotamDir(dir) => notam.dir = Some(dir),
                Entry::Expire(minutes) => expire_minutes = Some(minutes),
                Entry::Schedule(id, window) => {
                    let area = match carried.get_mut(&id) {
                        Some(area) => area,
                        None => {
                            let area = found.get(&id).cloned().ok_or_else(|| {
                                format!(
                                    "SUA file names {}, which the airspace model lacks; remove the area from the file",
                                    id_text(&id)
                                )
                            })?;
                            carried.entry(id).or_insert(area)
                        }
                    };
                    area.schedule = Some(window);
                }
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
            expire_minutes,
            notam,
        })
    }

    /// A set of these areas, in name order.
    #[cfg(test)]
    pub(crate) fn from_areas(mut areas: Vec<SuaArea>) -> SuaSet {
        areas.sort_by_key(|a| a.id);
        SuaSet {
            areas,
            expire_minutes: None,
            notam: Default::default(),
        }
    }

    /// The same set with the file's `EXPIRE` of this many minutes.
    #[cfg(test)]
    pub(crate) fn with_expire(mut self, minutes: u32) -> SuaSet {
        self.expire_minutes = Some(minutes);
        self
    }

    /// One line for each part-time area that has neither a schedule nor an `EXPIRE`, so an
    /// INACTIVE set on it never expires: the gap is said at the start, not found later.
    pub fn no_expiry_lines(&self) -> Vec<String> {
        if self.expire_minutes.is_some() {
            return Vec::new();
        }
        self.areas
            .iter()
            .filter(|a| a.start == SuaStatus::Unknown && a.schedule.is_none())
            .map(|a| {
                format!(
                    "SUA {} is part-time with no schedule and no EXPIRE: an INACTIVE set on it never expires",
                    id_text(&a.id)
                )
            })
            .collect()
    }

    /// Brings the areas to `time_ns`. A scheduled area nobody has held takes the state its window
    /// gives; a controller's INACTIVE past its time is dropped and its area goes back to the state
    /// its schedule gives (unknown with none). The areas that expired are returned, for the
    /// caller to record and say.
    pub fn advance(&mut self, time_ns: i64) -> Vec<SuaExpiry> {
        let mut expired = Vec::new();
        let minute = minute_of_day(time_ns);
        let now_s = time_ns.div_euclid(1_000_000_000);
        self.notam.prune(now_s);
        let active = self.notam.active(now_s);
        self.draw_restrictions(now_s, &active);
        for area in &mut self.areas {
            let scheduled = area.schedule.map(|window| {
                if in_window(window, minute) {
                    SuaStatus::Active
                } else {
                    SuaStatus::Inactive
                }
            });
            let noticed = active.contains(&area.id);
            // A notice that begins makes the area active; one that ends gives back what held,
            // unless a controller has entered the area since.
            if noticed && !self.notam.on.contains_key(&area.id) {
                let before = crate::notam_sua::Before {
                    status: area.status,
                    explicit: area.explicit,
                    from_schedule: area.from_schedule,
                    hold: area.hold.take(),
                    entered: false,
                };
                self.notam.on.insert(area.id, before);
                (area.status, area.explicit, area.from_schedule) = (SuaStatus::Active, true, false);
                let id = id_text(&area.id);
                self.notam.say(format!("SUA {id} NOW ACTIVE BY NOTAM"));
                continue;
            }
            if !noticed {
                if let Some(before) = self.notam.on.remove(&area.id).filter(|b| !b.entered) {
                    area.status = before.status;
                    area.explicit = before.explicit;
                    area.from_schedule = before.from_schedule;
                    area.hold = before.hold;
                    let (id, word) = (id_text(&area.id), area.status.word());
                    self.notam.say(format!("SUA {id} NOW {word} BY NOTAM"));
                }
            }
            let by_schedule = if noticed {
                Some(SuaStatus::Active)
            } else {
                scheduled
            };
            if let Some(hold) = area.hold {
                if time_ns < hold.until_ns {
                    continue;
                }
                area.hold = None;
                area.status = by_schedule.unwrap_or(SuaStatus::Unknown);
                area.explicit = by_schedule.is_some();
                area.from_schedule = by_schedule.is_some();
                // An INACTIVE that runs out under a notice leaves nothing to give back.
                if let Some(before) = self.notam.on.get_mut(&area.id) {
                    let base = scheduled.is_some();
                    (before.status, before.explicit) = (area.start, base);
                    (before.from_schedule, before.hold, before.entered) = (base, None, false);
                }
                expired.push(SuaExpiry {
                    id: area.id,
                    principal: hold.principal,
                    time_ns: hold.until_ns,
                    after: area.status,
                });
            } else if let Some(status) = by_schedule {
                // The schedule speaks for the area until a controller sets it; a status the
                // controller set stays until it expires or is set again.
                if !area.explicit || area.from_schedule {
                    area.status = status;
                    area.explicit = true;
                    area.from_schedule = true;
                }
            }
        }
        expired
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

    /// Appends what the run and its controllers have set on each area (a session's state); the
    /// areas themselves come from the run's files.
    pub(crate) fn status_encode(&self, enc: &mut Enc) {
        let SuaSet {
            areas,
            expire_minutes: _,
            notam,
        } = self;
        notam.encode(enc);
        enc.usize(areas.len());
        for area in areas {
            let SuaArea {
                id,
                name: _,
                start: _,
                status,
                explicit,
                rings: _,
                limits: _,
                volumes_left_out: _,
                schedule: _,
                from_schedule,
                hold,
            } = area;
            enc.raw(id);
            enc.u8(status.code());
            enc.bool(*explicit);
            enc.bool(*from_schedule);
            option_encode(enc, *hold, |e, held| {
                let SuaHold {
                    until_ns,
                    principal,
                } = held;
                e.i64(until_ns);
                e.u64(principal);
            });
        }
    }

    /// Reads what [`SuaSet::status_encode`] wrote into the same areas.
    pub(crate) fn status_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.notam.decode(dec)?;
        self.areas
            .retain(|area| !crate::notam_sua::is_restriction(&area.id));
        let count = dec.len(self.areas.len() + crate::notam_sua::ROOM, "sua.areas")?;
        for at in 0..count {
            let id = dec.arr()?;
            self.restore_restriction(id);
            let area = self.areas.get_mut(at).filter(|area| area.id == id);
            let area = area.ok_or(CodecError::BadValue("sua.areas"))?;
            area.status =
                SuaStatus::from_code(dec.u8()?).ok_or(CodecError::BadValue("sua.status"))?;
            area.explicit = dec.bool()?;
            area.from_schedule = dec.bool()?;
            area.hold = option_decode(dec, |d| {
                Ok(SuaHold {
                    until_ns: d.i64()?,
                    principal: d.u64()?,
                })
            })?;
        }
        refuse_unless(count == self.areas.len(), "sua.areas")
    }

    /// A number that differs whenever the outlines drawn do.
    pub(crate) fn outlines_print(&self) -> u64 {
        let points = self.active_rings().flat_map(|ring| {
            let ends = std::iter::once((ring.len() as i32, 0));
            ends.chain(ring.iter().copied())
        });
        points.fold(0u64, |sum, (lat, lon)| {
            let point = (u64::from(lat as u32) << 32) | u64::from(lon as u32);
            sum.wrapping_mul(31).wrapping_add(point.wrapping_add(1))
        })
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

    /// Sets an area's status as a controller's command at `time_ns`. An INACTIVE is held until
    /// the next change of the area's schedule (the end of the window it was given in) or `EXPIRE`
    /// minutes on, whichever is first; with neither it is held for good. The status before, or why
    /// not.
    pub fn set_held(
        &mut self,
        id: &SuaId,
        status: SuaStatus,
        time_ns: i64,
        principal: u64,
    ) -> Result<SuaStatus, String> {
        let expire = self.expire_minutes;
        let before = self.set(id, status)?;
        let area = self
            .areas
            .binary_search_by(|a| a.id.cmp(id))
            .ok()
            .and_then(|i| self.areas.get_mut(i))
            .ok_or_else(|| format!("{} is not an area this run carries", id_text(id)))?;
        area.from_schedule = false;
        area.hold = None;
        if let Some(before) = self.notam.on.get_mut(id) {
            before.entered = true;
        }
        if status == SuaStatus::Inactive {
            let by_schedule = area.schedule.map(|window| next_change_ns(window, time_ns));
            let by_limit =
                expire.map(|m| time_ns.saturating_add(i64::from(m).saturating_mul(NS_PER_MINUTE)));
            let until = match (by_schedule, by_limit) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            area.hold = until.map(|until_ns| SuaHold {
                until_ns,
                principal,
            });
        }
        Ok(before)
    }

    /// Outlines and positions in all, for the display list reservation.
    pub fn totals(&self) -> (usize, usize) {
        let rings = self.areas.iter().flat_map(|a| &a.rings);
        // With a notice folder, the room of the restrictions that may come (OA-DSP-207).
        let room = self
            .notam
            .dir
            .as_ref()
            .map_or(0, |_| crate::notam_sua::ROOM);
        let points = room * crate::notam_shape::MAX_POINTS;
        let own: usize = rings.clone().map(Vec::len).sum();
        (rings.count() + room, own + points)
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
    let audit = match receipt.audit_sequence {
        AUDIT_QUEUED => "RECORDING".to_owned(),
        AUDIT_NOT_RECORDED => "NOT RECORDED; REPORT TO TECHNICIAN".to_owned(),
        sequence => format!("AUDIT {sequence}"),
    };
    let mut line = format!(
        "SUA UNIT {unit} {} {} (WAS {}) {audit}",
        id_text(&receipt.id),
        receipt.after.word(),
        receipt.before.word(),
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

/// What the console says of an INACTIVE that expired: the area is back to its schedule's state or
/// unknown, and the controller is asked to enter it again.
pub fn expiry_line(expiry: &SuaExpiry) -> String {
    let id = id_text(&expiry.id);
    format!(
        "SUA {id} INACTIVE EXPIRED, NOW {}; ENTER SUA {id} ACTIVE OR INACTIVE",
        expiry.after.word()
    )
}

/// Puts an expiry on the entry chain as a `SUA-V1` record of the unit that set the INACTIVE, where
/// `sink` says. An expiry is not a command and has no refusal: it has happened and cannot be undone,
/// so a session that defers its records queues it like an end record, and one that is lost is
/// counted by the sink.
pub(crate) fn record_expiry(
    audit: &mut AlertControlAudit,
    expiry: &SuaExpiry,
    sink: &mut Sink<'_>,
) {
    let event = expiry_event(audit, expiry);
    sink.put(audit, event, Record::Command);
}

/// The record of an expiry, or `None` when it cannot be made: the unit has no role in the registry
/// or the time is out of range.
fn expiry_event(audit: &AlertControlAudit, expiry: &SuaExpiry) -> Option<Event> {
    let role = oa_audit_core::authorize_principal(
        &audit.registry,
        expiry.principal,
        Action::ControllerEntry,
    )
    .ok()?;
    let time_ns = u64::try_from(expiry.time_ns).ok()?;
    let id = id_text(&expiry.id);
    let details = format!(
        "SUA-V1\nunit\t{}\narea\t{id}\nrequest\tEXPIRE\nresult\texpired\nafter\t{}\n",
        expiry.principal,
        expiry.after.word()
    );
    let target_text = format!("SUA unit={} {id}", expiry.principal);
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes()).ok()?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes()).ok()?;
    let event = Event {
        principal: expiry.principal,
        role,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event).ok()?;
    Some(event)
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
    lost: &mut u64,
) -> Result<SuaReceipt, SuaRefusal> {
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
/// command waiting (pass 1), compared with the record admitted (pass 2), or queued with the
/// command taking effect at once (an area made ACTIVE draws at its own input whatever the disk
/// does).
pub(crate) fn run_with(
    outcome: Result<SuaStatus, String>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    cmd: &SuaCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<SuaReceipt>, SuaRefusal> {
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
        Ok(_) if !sink.skips_clock() && clock_ns.is_some_and(|clock| cmd.time_ns < clock) => {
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
        Landing::Refused { reason, audited } => return Err(SuaRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(_) => refuse(format!("SUA audit append: {error:?}; REPORT TO TECHNICIAN")),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    match outcome {
        Ok(before) => Ok(Pass::Done(SuaReceipt {
            audit_sequence,
            id: cmd.request.id,
            before,
            after: cmd.request.status,
            volumes_probed: 0,
            volumes_left_out: 0,
            volumes_without_area: 0,
            overrides_source: false,
        })),
        Err(reason) => Err(SuaRefusal {
            reason,
            audited: true,
        }),
    }
}

/// The refusal record of a held command that is refused before or after it took effect, from the
/// command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    cmd: &SuaCommand,
    reason: &str,
) -> Option<Event> {
    let role =
        oa_audit_core::authorize_principal(&audit.registry, cmd.principal, Action::ControllerEntry)
            .ok()?;
    let time_ns = u64::try_from(cmd.time_ns).ok()?;
    audit_event(cmd, time_ns, role, Err(reason)).ok()
}

/// What a command that waited for its record says when it took effect: the words after its label.
pub fn done_text(receipt: &SuaReceipt) -> String {
    let mut text = format!(
        "ACCEPTED {} (WAS {}) AUDIT {}",
        receipt.after.word(),
        receipt.before.word(),
        receipt.audit_sequence
    );
    if receipt.volumes_left_out > 0 {
        let _ = write!(
            text,
            " NO OUTLINE {} PROBED {}",
            receipt.volumes_left_out, receipt.volumes_probed
        );
    }
    if receipt.volumes_without_area > 0 {
        let _ = write!(text, " NO AREA {}", receipt.volumes_without_area);
    }
    if receipt.overrides_source {
        text.push_str(" (OVERRIDES SOURCE)");
    }
    text
}

/// The key a command's area has among the held commands: nonzero, the same for the same name.
pub(crate) fn subject_key(id: &SuaId) -> u64 {
    // FNV-1a over the name's bytes; a zero hash (never seen) is kept off the whole-table key.
    let hash = id.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash.max(1)
}

/// A console SUA action.
// A7.2: cold struct, size guard waived; one per console row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaAction {
    pub request: SuaRequest,
}

/// The refusal for a status that is neither ACTIVE nor INACTIVE.
const STATUS_TEXT: &str = "SUA area ACTIVE or SUA area INACTIVE";

/// The status a code names (0 active, 1 inactive; the words read to the same codes).
pub(crate) fn status_from_code(code: u8) -> Result<SuaStatus, String> {
    match code {
        0 => Ok(SuaStatus::Active),
        1 => Ok(SuaStatus::Inactive),
        _ => Err(STATUS_TEXT.to_owned()),
    }
}

/// Reads `SUA id ACTIVE` and `SUA id INACTIVE`; `None` when the first word is not `SUA`. An area
/// the run does not carry is not a parse error: it is refused, and audited, when taken.
pub fn parse_sua(fields: &[&str]) -> Option<Result<SuaAction, String>> {
    if fields.first() != Some(&"SUA") {
        return None;
    }
    Some(match fields {
        ["SUA", id, word @ ("ACTIVE" | "INACTIVE")] => parse_id(id).and_then(|id| {
            Ok(SuaAction {
                request: SuaRequest {
                    id,
                    status: status_from_code(u8::from(*word == "INACTIVE"))?,
                },
            })
        }),
        _ => Err(STATUS_TEXT.to_owned()),
    })
}
