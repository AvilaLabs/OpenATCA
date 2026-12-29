//! NOTAMs of the FNS feed taken while the session runs, and what they make of the special use
//! areas (OA-DSP-204 to OA-DSP-206).
//!
//! The feed carries no airspace geometry. What is read is the NOTAM's number, its times and, from
//! its text, one fixed wording that names a special use area of the run and says it is active, or
//! the shape a temporary flight restriction states ([`crate::notam_shape`], OA-DSP-207), which is
//! an area of the run while the notice holds. Every other airspace notice is listed by number as
//! NOT DRAWN.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use oa_airspace::core::model::{
    boundary_source, point_kind, str_or_empty, Model, ALT_GROUND, ALT_UNKNOWN, ALT_UNLIMITED,
};
use oa_field_codec::{CodecError, Dec, Enc};
use oa_notam::Field;

use crate::input_log::LogInput;
use crate::metar_watch::{
    FileEvent, Read, TROUBLE_DIRECTORY, TROUBLE_FILE, TROUBLE_STOPPED, TROUBLE_TOO_MANY,
};
use crate::notam_shape::{Limits, Shape, Stated};
use crate::runtime::RegionalRuntime;
use crate::state_column::{option_decode, option_encode};
use crate::sua::{SuaArea, SuaHold, SuaId, SuaSet, SuaStatus, MAX_ID};
use crate::weather_watch::Watch;

/// The kind of the log record. A log may also hold kind 63, the form without a shape.
pub(crate) const RECORD_KIND: u8 = 65;
/// The most restrictions held with a shape.
pub(crate) const ROOM: usize = 64;
/// How far a circle's center may be from the distance its text gives from a fix.
const FIX_NM: f64 = 2.0;
/// The longest message read; the largest seen is 36 KB.
const MAX_FILE_BYTES: usize = 256 * 1024;
/// The most NOTAM numbers held.
const MAX_ITEMS: usize = 16_384;
/// How long after its end a number is remembered, so an older file of it brings nothing back.
const KEEP_S: i64 = 90 * 86_400;
/// The longest published name of an area.
const MAX_NAME: usize = 40;
/// The longest NOTAM number as it is written here.
const MAX_NUMBER: usize = 32;
/// How long before its start a notice that is not drawn comes onto the strip.
const SOON_S: i64 = 3_600;
/// How long a refused file is said.
const REFUSED_S: i64 = 3_600;
/// The bit of a standing trouble that says a file taken was not stored.
const NOT_RECORDED: u8 = 16;
/// The words that make a text a temporary flight restriction.
const TFR: [&str; 7] = [
    "TEMPORARY FLIGHT RESTRICTION",
    "91.137",
    "91.138",
    "91.141",
    "91.143",
    "91.145",
    "99.7",
];
/// Words in a location's place for no one center, the whole country's: every facility's own.
const NATIONAL: [&str; 2] = ["FDC", "ZZZ"];
/// What may stand before the area's name in the fixed wording.
const NIGHT: &str = "LGT OUT/NIGHT VISION GOGGLE TRAINING ";

/// A floor or ceiling as the airspace model writes one: feet or a sentinel, and whether above
/// the ground.
pub type Alt = (i32, bool);

/// What one message does.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived; at most two a message.
pub enum Act {
    /// The notice of this number ends at `at_s`: cancelled or replaced. `airspace` says it is
    /// worth remembering when the notice has not been seen.
    Ends {
        number: String,
        at_s: i64,
        airspace: bool,
    },
    /// An airspace notice. `name` is the area's published name, when the text gives one, with the
    /// limits it states; `readable` whether its times are read.
    Notice {
        number: String,
        issued_s: i64,
        name: Option<String>,
        readable: bool,
        limits: (Alt, Alt),
        start_s: i64,
        end_s: i64,
        shape: Stated,
    },
}

/// What one file gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per file.
pub struct NotamFile {
    pub acts: Vec<Act>,
    pub refused: u32,
}

/// One record of the input log.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived; one per file.
pub enum NotamRecord {
    /// One file, with what was read of it, so that a replay needs no directory and no store.
    File {
        size: u64,
        sha256: [u8; 32],
        stored: bool,
        received_s: i64,
        found: NotamFile,
    },
    /// Something wrong with the input began (`on`) or ended.
    Trouble { trouble: u8, on: bool },
}

impl Read for NotamFile {
    const ENDINGS: &'static [&'static str] = &[".xml"];
    const MAX_BYTES: usize = MAX_FILE_BYTES;

    fn read(bytes: &[u8], _at_s: i64) -> (Self, bool) {
        let Ok(mut parser) = oa_xml::Parser::new(oa_xml::Limits {
            max_input_bytes: MAX_FILE_BYTES,
            max_depth: 64,
            max_elements: 8_192,
            max_attributes: 16_384,
            max_attrs_per_elem: 64,
            max_name_len: 256,
            max_text_nodes: 16_384,
            max_ns_bindings: 256,
        }) else {
            return (Self::too_long(), true);
        };
        let window = oa_sealed::sealed_drop_window();
        let mut limits = oa_notam::Limits::new(window);
        limits.max_elements = 8_192;
        let mut decoder = oa_notam::new_decoder(limits);
        let mut rows = oa_notam::new_notams(1, 32 * 1024, 64, 4_096);
        let mut stats = oa_notam::new_stats(16);
        match oa_notam::decode_bytes(&mut parser, &mut decoder, bytes, &mut rows, &mut stats) {
            Ok(outcome) if outcome.sealed_dropped => (NotamFile::default(), true),
            Ok(_) => (acts(&rows).unwrap_or_else(Self::too_long), true),
            Err(oa_notam::DocError::Xml(_)) => (Self::too_long(), false),
            Err(_) => (Self::too_long(), true),
        }
    }

    fn too_long() -> Self {
        NotamFile {
            acts: Vec::new(),
            refused: 1,
        }
    }
}

/// `ZDC A0123/26`.
fn number_text(location: &[u8], series: &[u8], number: u32, year: u16) -> String {
    let mut text = format!(
        "{} {}{number:04}/{:02}",
        oa_notam::code_str(location),
        oa_notam::code_str(series),
        year % 100
    );
    text.truncate(MAX_NUMBER);
    text
}

/// What the message in row 0 does; `None` when it has no number to know it by.
fn acts(rows: &oa_notam::Notams) -> Option<NotamFile> {
    let row = oa_notam::row_at(rows, 0)?;
    let has = |field| oa_notam::has_field(rows, 0, field);
    if !has(Field::Number) || !has(Field::Location) {
        return None;
    }
    let number = number_text(&row.location, &row.series, row.number, row.year);
    let mut found = NotamFile::default();
    let text = oa_notam::text_of(rows, 0);
    let text = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let text = text.trim_end_matches('.');
    let selection = oa_notam::code_str(&row.selection);
    let airspace = selection.starts_with("QR") || about_airspace(text);
    if has(Field::Canceled) {
        let at_s = row.canceled_ms.div_euclid(1000);
        found.acts.push(Act::Ends {
            number,
            at_s,
            airspace,
        });
        return Some(found);
    }
    let start_s = has(Field::Start).then(|| row.start_ms.div_euclid(1000));
    let cancels = row.ntype == oa_notam::TYPE_CANCEL;
    let refers = has(Field::Ref) && (cancels || row.ntype == oa_notam::TYPE_REPLACE);
    if refers {
        found.acts.push(Act::Ends {
            number: number_text(&row.location, &row.ref_series, row.ref_number, row.ref_year),
            at_s: start_s.unwrap_or(0),
            airspace: true,
        });
    }
    if (refers && cancels) || !airspace {
        return Some(found);
    }
    // An end that is permanent, estimated or unknown holds until the notice is cancelled.
    let open = oa_notam::FLAG_PERMANENT | oa_notam::FLAG_ESTIMATED | oa_notam::FLAG_END_UNKNOWN;
    let end_s = if row.flags & open != 0 {
        Some(i64::MAX)
    } else {
        has(Field::End).then(|| row.end_ms.div_euclid(1000))
    };
    // A schedule is free text: when the area is active inside the period is not read.
    let scheduled = has(Field::Schedule) || oa_notam::field_error(rows, 0, Field::Schedule);
    let (name, limits) = fixed_form(text).map_or((None, Default::default()), |(n, l)| (Some(n), l));
    let read = name.is_none() && restriction(text);
    found.acts.push(Act::Notice {
        shape: read.then(|| crate::notam_shape::read(text)),
        number,
        issued_s: if has(Field::Issued) {
            row.issued_ms.div_euclid(1000)
        } else {
            0
        },
        name,
        readable: start_s.is_some() && end_s.is_some() && !scheduled,
        limits,
        start_s: start_s.unwrap_or(0),
        end_s: end_s.unwrap_or(i64::MAX),
    });
    Some(found)
}

/// Whether a text is a notice of a temporary restriction or of special use airspace.
fn about_airspace(text: &str) -> bool {
    let words = || text.split_ascii_whitespace();
    restriction(text)
        || words().any(|w| w == "ALTRV")
        || text.contains("RESTRICTED AREA")
        || text.contains("ALT RESERVATION")
        || (text.contains("AIRSPACE") && words().any(|w| w == "MOA" || numbered(w).is_some()))
}

/// Whether a text is a notice of a temporary flight restriction.
fn restriction(text: &str) -> bool {
    // A mark inside a number is none: an obstruction's height of 1499.7FT is no 99.7.
    let alone = |at| {
        !text
            .get(..at)
            .is_some_and(|t| t.ends_with(|c: char| c.is_ascii_digit()))
    };
    TFR.iter()
        .any(|mark| text.match_indices(mark).any(|(at, _)| alone(at)))
        || text.split_ascii_whitespace().any(|w| w == "TFR")
}

/// `R2501E` or `R-2501E` as the area's name `R-2501E`.
fn numbered(word: &str) -> Option<String> {
    let letter = word.chars().next().filter(|c| "RPW".contains(*c))?;
    let rest = word.get(1..)?;
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let tail = rest.get(digits..)?;
    let ok = digits >= 2 && tail.len() <= 1 && tail.bytes().all(|b| b.is_ascii_uppercase());
    ok.then(|| format!("{letter}-{rest}"))
}

pub(crate) fn altitude(text: &str) -> Option<Alt> {
    let digits = |t: &str| {
        let plain = !t.is_empty() && t.len() <= 6 && t.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| t.parse::<i32>().ok()).flatten()
    };
    match text {
        "SFC" => Some((ALT_GROUND, false)),
        "UNL" => Some((ALT_UNLIMITED, false)),
        _ => {
            if let Some(level) = text.strip_prefix("FL") {
                return Some((digits(level)?.saturating_mul(100), false));
            }
            let above_ground = text.strip_suffix(" AGL");
            let text = above_ground.unwrap_or_else(|| text.strip_suffix(" MSL").unwrap_or(text));
            Some((digits(text.strip_suffix("FT")?)?, above_ground.is_some()))
        }
    }
}

/// The area's published name and the limits of `AIRSPACE <name> ACT <low>-<high>`, or of the
/// same with `UP TO BUT NOT INCLUDING`, the one wording read.
fn fixed_form(text: &str) -> Option<(String, (Alt, Alt))> {
    let rest = text.strip_prefix("AIRSPACE ")?;
    let rest = rest.strip_prefix(NIGHT).unwrap_or(rest);
    let (name, limits) = rest.split_once(" ACT ")?;
    let below = limits.split_once(" UP TO BUT NOT INCLUDING ");
    let (low, high) = below.or_else(|| limits.split_once('-'))?;
    let (low, mut high) = (altitude(low)?, altitude(high)?);
    if below.is_some() {
        high.0 = high.0.saturating_sub(1);
    }
    let name = match name.split_once(' ') {
        _ if name.ends_with(" MOA") => name.to_owned(),
        Some((first, rest @ ("HIGH" | "LOW" | "NORTH" | "SOUTH"))) => {
            format!("{} {rest}", numbered(first)?)
        }
        Some(_) => return None,
        None => numbered(name)?,
    };
    (name.len() <= MAX_NAME).then_some((name, (low, high)))
}

/// Whether a notice's limits reach outside the area's, or cannot be compared with them.
fn outside((low, high): (Alt, Alt), (floor, ceiling): (Alt, Alt)) -> bool {
    let under = floor.0 != ALT_GROUND
        && (floor.0 == ALT_UNKNOWN
            || if low.0 == ALT_GROUND {
                floor.0 > 0
            } else {
                low.1 != floor.1 || low.0 < floor.0
            });
    let over = ceiling.0 != ALT_UNLIMITED
        && (ceiling.0 == ALT_UNKNOWN
            || high.0 == ALT_UNLIMITED
            || high.1 != ceiling.1
            || high.0 > ceiling.0);
    under || over
}

/// The limits of an area of two volumes: the lowest floor and the highest ceiling, unknown where
/// the two cannot be compared.
pub(crate) fn widest((floor, ceiling): (Alt, Alt), (low, high): (Alt, Alt)) -> (Alt, Alt) {
    let unknown = (ALT_UNKNOWN, false);
    let known = |a: Alt, b: Alt| a.0 != ALT_UNKNOWN && b.0 != ALT_UNKNOWN && a.1 == b.1;
    let floor = match (floor, low) {
        (a, b) if a.0 == ALT_GROUND || b.0 == ALT_GROUND => (ALT_GROUND, false),
        (a, b) if known(a, b) => (a.0.min(b.0), a.1),
        _ => unknown,
    };
    let ceiling = match (ceiling, high) {
        (a, b) if a.0 == ALT_UNLIMITED || b.0 == ALT_UNLIMITED => (ALT_UNLIMITED, false),
        (a, b) if known(a, b) => (a.0.max(b.0), a.1),
        _ => unknown,
    };
    (floor, ceiling)
}

/// Why a number is on the strip.
const DRAWN: u8 = 0;
const NOT_DRAWN: u8 = 1;
const LIMITS_NOT_DRAWN: u8 = 2;
/// Not drawn, at a location that is not this facility's: counted, and not on the strip.
const AT_ANOTHER: u8 = 3;
/// Not drawn for want of room among the restrictions.
const NO_ROOM: u8 = 4;
const NO_ROOM_WHY: &str = "NO ROOM";

/// The area name of a restriction's notice: `T` and its number without location and series.
fn area_id(number: &str) -> Option<SuaId> {
    let short = number.get(number.len().checked_sub(7)?..)?;
    let mut id = [0u8; MAX_ID];
    for (slot, byte) in id
        .iter_mut()
        .zip(std::iter::once(b'T').chain(short.bytes()))
    {
        *slot = byte;
    }
    Some(id)
}

pub(crate) fn is_restriction(id: &SuaId) -> bool {
    id.first() == Some(&b'T')
}

/// What a notice of a number makes of the run.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per number held.
struct Held {
    /// The areas it makes active.
    areas: Vec<SuaId>,
    listed: u8,
    start_s: i64,
    end_s: i64,
    /// A restriction's outline, which is its area; empty for every other notice and once ended.
    ring: Vec<(i32, i32)>,
    limits: Limits,
}

/// One NOTAM number.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; at most `MAX_ITEMS`.
struct Item {
    issued_s: i64,
    /// When a cancel or replace ends it, whether its notice has been seen or not.
    ends_s: i64,
    /// `None` for one only cancelled so far.
    notice: Option<Held>,
}

impl Item {
    fn end(&self) -> i64 {
        let own = self.notice.as_ref().map_or(i64::MAX, |held| held.end_s);
        own.min(self.ends_s)
    }
}

/// What an area was before a notice made it active, and whether a controller has entered it since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per area a notice holds.
pub(crate) struct Before {
    pub status: SuaStatus,
    pub explicit: bool,
    pub from_schedule: bool,
    pub hold: Option<SuaHold>,
    pub entered: bool,
}

type NotamWatch = Watch<FileEvent<NotamFile>>;

/// The notices a run holds, the folder its area file names, and what is wrong with it.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, size guard waived; one per run.
pub(crate) struct Book {
    pub(crate) dir: Option<PathBuf>,
    /// The floor and ceiling of each area of the run, from the airspace model.
    pub(crate) limits: BTreeMap<SuaId, (Alt, Alt)>,
    /// The locations that are this facility's ([`local`]); every one when the model names none.
    pub(crate) local: BTreeSet<String>,
    /// Where each navigation aid is, by identifier ([`navaids`]).
    pub(crate) fixes: BTreeMap<[u8; 3], Vec<(i32, i32)>>,
    /// The thread that reads the folder, once the session has begun to.
    watch: Option<Arc<Mutex<NotamWatch>>>,
    items: BTreeMap<String, Item>,
    /// The areas a notice holds active now.
    pub(crate) on: BTreeMap<SuaId, Before>,
    trouble: u8,
    refused_s: Option<i64>,
    full: bool,
    /// The notices of areas this run does not carry.
    elsewhere: u64,
    /// The second of the last frame.
    now_s: i64,
    /// Lines for the console, taken with the next frame.
    said: Vec<String>,
}

impl PartialEq for Book {
    fn eq(&self, other: &Book) -> bool {
        (&self.dir, &self.items, &self.on) == (&other.dir, &other.items, &other.on)
            && (self.trouble, self.refused_s, self.full)
                == (other.trouble, other.refused_s, other.full)
            && (self.elsewhere, self.now_s) == (other.elsewhere, other.now_s)
    }
}

impl Eq for Book {}

impl Book {
    pub(crate) fn of(limits: BTreeMap<SuaId, (Alt, Alt)>) -> Book {
        Book {
            limits,
            ..Book::default()
        }
    }

    /// Takes one record; `named` gives the run's areas of a published name.
    fn take(&mut self, record: &NotamRecord, named: impl Fn(&str) -> Vec<SuaId>) {
        let (stored, received_s, found) = match record {
            NotamRecord::Trouble { trouble, on } => return self.set_trouble(*trouble, *on),
            NotamRecord::File {
                stored,
                received_s,
                found,
                ..
            } => (*stored, *received_s, found),
        };
        self.set_trouble(NOT_RECORDED, !stored);
        if found.refused > 0 {
            self.refused_s = Some(received_s);
        }
        for act in &found.acts {
            match act {
                Act::Ends {
                    number,
                    at_s,
                    airspace,
                } => {
                    if self.items.contains_key(number) || (*airspace && self.room(received_s)) {
                        let item = self.item(number);
                        item.ends_s = item.ends_s.min(*at_s);
                    }
                }
                Act::Notice {
                    number,
                    issued_s,
                    name,
                    readable,
                    limits,
                    start_s,
                    end_s,
                    shape,
                } => {
                    let older = |i: &Item| i.notice.is_some() && *issued_s < i.issued_s;
                    let known = self.items.contains_key(number);
                    if self.items.get(number).is_some_and(older)
                        || !(known || self.room(received_s))
                    {
                        continue;
                    }
                    let areas = name.as_deref().map(&named);
                    let elsewhere = areas.as_ref().is_some_and(Vec::is_empty);
                    let mut areas = areas.filter(|_| *readable).unwrap_or_default();
                    let beyond = |id| {
                        let held = self.limits.get(id);
                        held.is_none_or(|&held| outside(*limits, held))
                    };
                    let location = number.split(' ').next().unwrap_or_default();
                    let named = self.local.contains(location) || NATIONAL.contains(&location);
                    let away = !self.local.is_empty() && !named;
                    let (mut ring, mut waters, mut why) = (Vec::new(), false, None);
                    let mut stated_limits = Limits::default();
                    if let Some(stated) = shape.as_ref().filter(|_| !away) {
                        match self.judge(number, stated, *readable, found, received_s) {
                            Ok((id, shape)) => {
                                areas = vec![id];
                                (ring, waters) = (shape.ring.clone(), shape.waters);
                                stated_limits = shape.limits.clone();
                            }
                            Err(refused) => why = Some(refused),
                        }
                    }
                    let listed = match () {
                        () if waters => LIMITS_NOT_DRAWN,
                        () if why == Some(NO_ROOM_WHY) => NO_ROOM,
                        () if !ring.is_empty() => DRAWN,
                        () if elsewhere => DRAWN,
                        () if areas.is_empty() && away => AT_ANOTHER,
                        () if areas.is_empty() => NOT_DRAWN,
                        () if areas.iter().any(beyond) => LIMITS_NOT_DRAWN,
                        () => DRAWN,
                    };
                    let held = Some(Held {
                        areas,
                        listed,
                        start_s: *start_s,
                        end_s: *end_s,
                        ring,
                        limits: stated_limits,
                    });
                    let item = self.item(number);
                    let before = std::mem::replace(&mut item.notice, held);
                    item.issued_s = *issued_s;
                    if elsewhere && before.is_none() {
                        self.elsewhere = self.elsewhere.saturating_add(1);
                    }
                    if listed != DRAWN && before.map(|b| b.listed) != Some(listed) {
                        let why = why.map_or_else(String::new, |why| format!(": {why}"));
                        let line = format!("NOTAM {number} {}{why}", words(listed));
                        self.said.push(line);
                    }
                }
            }
        }
    }

    /// Whether a restriction's shape is drawn, and as what area; else why not. `file` is the
    /// message's own, whose replaced notice leaves its room.
    fn judge<'a>(
        &self,
        number: &str,
        stated: &'a Result<Shape, crate::notam_shape::Refused>,
        readable: bool,
        file: &NotamFile,
        now_s: i64,
    ) -> Result<(SuaId, &'a Shape), &'static str> {
        let shape = stated.as_ref().map_err(|refused| refused.why())?;
        if !readable {
            return Err("SCHEDULED OR TIMES NOT READ");
        }
        let apart = |fix: &crate::notam_shape::Fix| {
            let at = self.fixes.get(&fix.ident)?;
            let (lat, lon) = fix.center;
            let stated_nm = f64::from(fix.tenths) / 10.0;
            let near = |&(fix_lat, fix_lon): &(i32, i32)| {
                oa_airspace::core::geom::distance_e7(fix_lat, fix_lon, lat, lon)
                    .is_ok_and(|m| (m / 1852.0 - stated_nm).abs() <= FIX_NM)
            };
            Some(!at.iter().any(near))
        };
        if shape.fix.as_ref().and_then(apart) == Some(true) {
            return Err("CENTER NOT AT ITS FIX");
        }
        let id = area_id(number).ok_or("ITS NUMBER MAKES NO AREA NAME")?;
        let replaced = |other: &str| {
            let ends = |act: &Act| matches!(act, Act::Ends { number, .. } if number == other);
            other == number || file.acts.iter().any(ends)
        };
        let mut held = self.items.iter().filter(|(other, item)| {
            let shaped = item.notice.as_ref().is_some_and(|h| !h.ring.is_empty());
            shaped && item.end() > now_s && !replaced(other)
        });
        if held.clone().any(|(other, _)| area_id(other) == Some(id)) {
            return Err("ANOTHER NOTICE HAS ITS AREA NAME");
        }
        if held.nth(ROOM - 1).is_some() {
            return Err(NO_ROOM_WHY);
        }
        Ok((id, shape))
    }

    /// The restrictions that are areas at `now_s`: the area's name, the number and what is held.
    fn drawn(&self, now_s: i64) -> impl Iterator<Item = (SuaId, &str, &Held)> {
        self.items.iter().filter_map(move |(number, item)| {
            let held = item.notice.as_ref()?;
            let now = held.start_s <= now_s && now_s < item.end() && !held.ring.is_empty();
            let id = now.then(|| area_id(number))??;
            Some((id, number.as_str(), held))
        })
    }

    fn item(&mut self, number: &str) -> &mut Item {
        self.items.entry(number.to_owned()).or_insert(Item {
            issued_s: 0,
            ends_s: i64::MAX,
            notice: None,
        })
    }

    /// Whether a new number can be held, dropping the one that ended longest ago to make room.
    fn room(&mut self, now_s: i64) -> bool {
        if self.items.len() < MAX_ITEMS {
            return true;
        }
        let ended = self.items.iter().filter(|(_, i)| i.end() <= now_s);
        let oldest = ended.min_by_key(|(_, i)| i.end()).map(|(n, _)| n.clone());
        self.full |= oldest.is_none();
        oldest.and_then(|n| self.items.remove(&n)).is_some()
    }

    fn set_trouble(&mut self, bit: u8, on: bool) {
        self.trouble = if on {
            self.trouble | bit
        } else {
            self.trouble & !bit
        };
    }

    /// Brings the book to `now_s`: what ended long ago is forgotten.
    pub(crate) fn prune(&mut self, now_s: i64) {
        self.now_s = now_s;
        self.items
            .retain(|_, i| i.end().saturating_add(KEEP_S) > now_s);
        self.full &= self.items.len() >= MAX_ITEMS;
        for item in self.items.values_mut() {
            let ended = item.end() <= now_s;
            if let Some(held) = item.notice.as_mut().filter(|_| ended) {
                held.ring = Vec::new();
            }
        }
        self.refused_s = self
            .refused_s
            .filter(|&at| now_s.saturating_sub(at) <= REFUSED_S);
    }

    /// The areas a notice holds at `now_s`.
    pub(crate) fn active(&self, now_s: i64) -> BTreeSet<SuaId> {
        let now = |item: &Item| {
            let held = item.notice.as_ref()?;
            (held.start_s <= now_s && now_s < item.end()).then(|| held.areas.clone())
        };
        self.items.values().filter_map(now).flatten().collect()
    }

    pub(crate) fn say(&mut self, line: String) {
        self.said.push(line);
    }

    pub(crate) fn take_said(&mut self) -> Vec<String> {
        std::mem::take(&mut self.said)
    }

    /// The strip's words: what is wrong with the input, and the notices not drawn.
    pub(crate) fn notice(&self) -> Option<String> {
        let trouble = [
            (TROUBLE_STOPPED, "NOTAM READER STOPPED"),
            (TROUBLE_DIRECTORY, "NOTAM FOLDER NOT READ"),
            (TROUBLE_FILE, "NOTAM FILE NOT READ"),
            (TROUBLE_TOO_MANY, "NOTAM FOLDER FULL"),
            (NOT_RECORDED, "NOTAM NOT RECORDED"),
        ];
        let mut parts: Vec<String> = trouble
            .iter()
            .find(|(bit, _)| self.trouble & bit != 0)
            .map(|(_, text)| (*text).to_owned())
            .into_iter()
            .collect();
        parts.extend(self.refused_s.map(|_| "NOTAM REFUSED".to_owned()));
        parts.extend(self.full.then(|| "NOTAM LIST FULL".to_owned()));
        let roomless = |item: &Item| {
            item.end() > self.now_s && item.notice.as_ref().is_some_and(|h| h.listed == NO_ROOM)
        };
        let room_full = self.items.values().any(roomless);
        parts.extend(room_full.then(|| "NOTAM TFR ROOM FULL".to_owned()));
        for listed in [NOT_DRAWN, LIMITS_NOT_DRAWN] {
            let mut numbers = self.items.iter().filter_map(|(number, item)| {
                let held = item.notice.as_ref()?;
                // One whose start was not read has 0, and is always on.
                let soon = listed != NOT_DRAWN || held.start_s <= self.now_s.saturating_add(SOON_S);
                let of = held.listed == listed || (listed == NOT_DRAWN && held.listed == NO_ROOM);
                let shown = of && item.end() > self.now_s && soon;
                shown.then_some(number)
            });
            if let Some(first) = numbers.next() {
                let more = match numbers.count() {
                    0 => String::new(),
                    n => format!(" +{n}"),
                };
                parts.push(format!("NOTAM {} {first}{more}", words(listed)));
            }
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// The numbers held that are another facility's.
    fn at_another(&self) -> usize {
        let held = self.items.values().filter_map(|item| item.notice.as_ref());
        held.filter(|held| held.listed == AT_ANOTHER).count()
    }

    /// Appends what the notices have made of the run (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        enc.u8(self.trouble);
        enc.bool(self.full);
        enc.u64(self.elsewhere);
        enc.i64(self.now_s);
        option_encode(enc, self.refused_s, Enc::i64);
        enc.usize(self.on.len());
        for (id, before) in &self.on {
            enc.raw(id);
            enc.u8(before.status.code());
            enc.bool(before.explicit);
            enc.bool(before.from_schedule);
            enc.bool(before.entered);
            option_encode(enc, before.hold, |e, held| {
                e.i64(held.until_ns);
                e.u64(held.principal);
            });
        }
        enc.usize(self.items.len());
        for (number, item) in &self.items {
            str_encode(number, enc);
            enc.i64(item.issued_s);
            enc.i64(item.ends_s);
            enc.bool(item.notice.is_some());
            if let Some(held) = &item.notice {
                enc.usize(held.areas.len());
                for id in &held.areas {
                    enc.raw(id);
                }
                enc.u8(held.listed);
                enc.i64(held.start_s);
                enc.i64(held.end_s);
                crate::notam_shape::ring_encode(&held.ring, enc);
                crate::notam_shape::limits_encode(&held.limits, enc);
            }
        }
    }

    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.trouble = dec.u8()?;
        self.full = dec.bool()?;
        self.elsewhere = dec.u64()?;
        self.now_s = dec.i64()?;
        self.refused_s = option_decode(dec, |d| d.i64())?;
        self.on.clear();
        for _ in 0..dec.len(MAX_ITEMS, "notam areas")? {
            let id = dec.arr()?;
            let status = SuaStatus::from_code(dec.u8()?);
            let before = Before {
                status: status.ok_or(CodecError::BadValue("notam status"))?,
                explicit: dec.bool()?,
                from_schedule: dec.bool()?,
                entered: dec.bool()?,
                hold: option_decode(dec, |d| {
                    Ok(SuaHold {
                        until_ns: d.i64()?,
                        principal: d.u64()?,
                    })
                })?,
            };
            self.on.insert(id, before);
        }
        self.items.clear();
        for _ in 0..dec.len(MAX_ITEMS, "notam numbers")? {
            let number = str_decode(dec, MAX_NUMBER)?;
            let (issued_s, ends_s) = (dec.i64()?, dec.i64()?);
            let mut notice = None;
            if dec.bool()? {
                let mut areas = Vec::new();
                for _ in 0..dec.len(1 << 12, "notam areas")? {
                    areas.push(dec.arr()?);
                }
                notice = Some(Held {
                    areas,
                    listed: dec.u8()?,
                    start_s: dec.i64()?,
                    end_s: dec.i64()?,
                    ring: crate::notam_shape::ring_decode(dec)?,
                    limits: crate::notam_shape::limits_decode(dec)?,
                });
            }
            let item = Item {
                issued_s,
                ends_s,
                notice,
            };
            self.items.insert(number, item);
        }
        Ok(())
    }
}

fn words(listed: u8) -> &'static str {
    if listed == LIMITS_NOT_DRAWN {
        "LIMITS NOT DRAWN"
    } else {
        "NOT DRAWN"
    }
}

pub(crate) fn str_encode(text: &str, enc: &mut Enc) {
    enc.usize(text.len());
    enc.raw(text.as_bytes());
}

pub(crate) fn str_decode(dec: &mut Dec<'_>, max: usize) -> Result<String, CodecError> {
    let mut bytes = Vec::new();
    for _ in 0..dec.len(max, "notam text")? {
        bytes.push(dec.u8()?);
    }
    String::from_utf8(bytes).map_err(|_| CodecError::BadValue("notam text"))
}

pub(crate) fn encode(record: &NotamRecord, enc: &mut Enc) -> u8 {
    match record {
        NotamRecord::File {
            size,
            sha256,
            stored,
            received_s,
            found,
        } => {
            enc.u8(0);
            enc.u64(*size);
            enc.raw(sha256);
            enc.bool(*stored);
            enc.i64(*received_s);
            enc.u32(found.refused);
            enc.usize(found.acts.len());
            for act in &found.acts {
                match act {
                    Act::Ends {
                        number,
                        at_s,
                        airspace,
                    } => {
                        enc.u8(0);
                        str_encode(number, enc);
                        enc.i64(*at_s);
                        enc.bool(*airspace);
                    }
                    Act::Notice {
                        number,
                        issued_s,
                        name,
                        readable,
                        limits: (low, high),
                        start_s,
                        end_s,
                        shape,
                    } => {
                        enc.u8(1);
                        str_encode(number, enc);
                        enc.i64(*issued_s);
                        str_encode(name.as_deref().unwrap_or(""), enc);
                        enc.bool(*readable);
                        for (ft, above_ground) in [low, high] {
                            enc.i32(*ft);
                            enc.bool(*above_ground);
                        }
                        enc.i64(*start_s);
                        enc.i64(*end_s);
                        crate::notam_shape::encode(shape, enc);
                    }
                }
            }
        }
        NotamRecord::Trouble { trouble, on } => {
            enc.u8(1);
            enc.u8(*trouble);
            enc.bool(*on);
        }
    }
    RECORD_KIND
}

pub(crate) fn decode(dec: &mut Dec<'_>, kind: u8) -> Result<LogInput, CodecError> {
    let record = match dec.u8()? {
        0 => {
            let size = dec.u64()?;
            let sha256 = dec.arr::<32>()?;
            let stored = dec.bool()?;
            let received_s = dec.i64()?;
            let refused = dec.u32()?;
            let mut acts = Vec::new();
            for _ in 0..dec.len(2, "notam acts")? {
                acts.push(match dec.u8()? {
                    0 => Act::Ends {
                        number: str_decode(dec, MAX_NUMBER)?,
                        at_s: dec.i64()?,
                        airspace: dec.bool()?,
                    },
                    1 => Act::Notice {
                        number: str_decode(dec, MAX_NUMBER)?,
                        issued_s: dec.i64()?,
                        name: Some(str_decode(dec, MAX_NAME)?).filter(|n| !n.is_empty()),
                        readable: dec.bool()?,
                        limits: ((dec.i32()?, dec.bool()?), (dec.i32()?, dec.bool()?)),
                        start_s: dec.i64()?,
                        end_s: dec.i64()?,
                        shape: match kind {
                            RECORD_KIND => crate::notam_shape::decode(dec)?,
                            _ => None,
                        },
                    },
                    _ => return Err(CodecError::BadValue("notam act")),
                });
            }
            NotamRecord::File {
                size,
                sha256,
                stored,
                received_s,
                found: NotamFile { acts, refused },
            }
        }
        1 => NotamRecord::Trouble {
            trouble: dec.u8()?,
            on: dec.bool()?,
        },
        _ => return Err(CodecError::BadValue("notam record")),
    };
    Ok(LogInput::Notam(record))
}

/// Applies one record; the words of the log's evidence. A training session refuses the notices:
/// they are real and its traffic is not.
pub(crate) fn apply(runtime: &mut RegionalRuntime, record: &NotamRecord) -> Result<String, String> {
    crate::training::LinkGuard::new(crate::runtime::regional_session_mode(runtime))
        .admit(&crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name: "the notices of the area file's NOTAM-DIR",
        })
        .map_err(|refused| refused.text)?;
    crate::surveillance::surveillance_sua_mut(&mut runtime.surveillance)
        .ok_or("notices for a session without special use areas")?
        .take_notam(record);
    Ok(match record {
        NotamRecord::File { sha256, found, .. } => format!(
            "notam file {} acts {} refused {}",
            oa_sha256::to_hex(sha256),
            found.acts.len(),
            found.refused
        ),
        NotamRecord::Trouble { trouble, on } => {
            format!("notam trouble {trouble} {}", u8::from(*on))
        }
    })
}

/// The area a restriction is, before any status is on it.
fn area_of(id: SuaId, number: &str, held: &Held) -> SuaArea {
    SuaArea {
        id,
        name: number.to_owned(),
        start: SuaStatus::Unknown,
        status: SuaStatus::Unknown,
        explicit: false,
        rings: vec![held.ring.clone()],
        limits: Some(held.limits.clone()),
        volumes_left_out: 0,
        schedule: None,
        from_schedule: false,
        hold: None,
    }
}

impl SuaSet {
    /// Makes the run's restriction areas those of the notices that hold at `now_s`, which
    /// `active` names.
    pub(crate) fn draw_restrictions(&mut self, now_s: i64, active: &BTreeSet<SuaId>) {
        let (areas, book) = (&mut self.areas, &mut self.notam);
        areas.retain(|area| {
            let kept = !is_restriction(&area.id) || active.contains(&area.id);
            if !kept {
                book.on.remove(&area.id);
                let id = crate::sua::id_text(&area.id);
                book.said.push(format!("SUA {id} REMOVED BY NOTAM"));
            }
            kept
        });
        for (id, number, held) in book.drawn(now_s) {
            match areas.binary_search_by(|a| a.id.cmp(&id)) {
                Err(at) => areas.insert(at, area_of(id, number, held)),
                Ok(at) => {
                    let of_another = |a: &&mut SuaArea| {
                        a.rings.first() != Some(&held.ring)
                            || a.limits.as_ref() != Some(&held.limits)
                    };
                    if let Some(area) = areas.get_mut(at).filter(of_another) {
                        *area = SuaArea {
                            status: area.status,
                            explicit: area.explicit,
                            from_schedule: area.from_schedule,
                            hold: area.hold,
                            ..area_of(id, number, held)
                        };
                    }
                }
            }
        }
    }

    /// The restriction area of this name while a state is read, from the notices read before it.
    pub(crate) fn restore_restriction(&mut self, id: SuaId) {
        if !is_restriction(&id) {
            return;
        }
        let of_id = |(number, item): (&String, &Item)| {
            let held = item.notice.as_ref().filter(|h| !h.ring.is_empty())?;
            (area_id(number) == Some(id)).then(|| area_of(id, number, held))
        };
        if let Some(area) = self.notam.items.iter().find_map(of_id) {
            if let Err(at) = self.areas.binary_search_by(|a| a.id.cmp(&id)) {
                self.areas.insert(at, area);
            }
        }
    }

    pub(crate) fn take_notam(&mut self, record: &NotamRecord) {
        let mut book = std::mem::take(&mut self.notam);
        book.take(record, |name| {
            let of_name = self.areas().iter().filter(|area| area.name == name);
            of_name.map(|area| area.id).collect()
        });
        self.notam = book;
    }
}

/// Where the model's navigation aids are, for the fix a circle's center is also given by.
pub(crate) fn navaids(model: &Model) -> BTreeMap<[u8; 3], Vec<(i32, i32)>> {
    use point_kind::{DME, NDB, TACAN, VOR, VORTAC, VOR_DME};
    let p = &model.points;
    let mut found: BTreeMap<[u8; 3], Vec<(i32, i32)>> = BTreeMap::new();
    let points = p.kind.iter().zip(&p.ident).zip(p.lat.iter().zip(&p.lon));
    for ((&kind, &ident), (&lat, &lon)) in points {
        let aid = [VOR, VORTAC, VOR_DME, DME, TACAN, NDB].contains(&kind);
        let ident = str_or_empty(&model.strings, ident).as_bytes().try_into();
        if let Some(ident) = ident.ok().filter(|_| aid) {
            found.entry(ident).or_default().push((lat, lon));
        }
    }
    found
}

/// This facility's locations: the model's centers (its own and its neighbours) and airports.
pub(crate) fn local(model: &Model) -> BTreeSet<String> {
    let text = |&ix| str_or_empty(&model.strings, ix);
    let (b, p) = (&model.boundaries, &model.points);
    let centres = b.source.iter().zip(&b.facility);
    let centres = centres.filter(|(&source, _)| source == boundary_source::NASR_ARB);
    let airports = p.kind.iter().zip(p.ident.iter().zip(&p.alt_ident));
    let airports = airports.filter(|(&kind, _)| kind == point_kind::AIRPORT);
    let idents = airports.flat_map(|(_, (ident, alt))| [ident, alt]);
    let all = centres.map(|(_, ix)| ix).chain(idents).map(text);
    all.filter(|t| !t.is_empty()).map(str::to_owned).collect()
}

/// The lines of notices read and not on the strip: of areas the run does not carry, and of
/// other facilities.
pub(crate) fn say_elsewhere(runtime: &RegionalRuntime) {
    let set = crate::surveillance::surveillance_sua(&runtime.surveillance);
    let count = set.map_or(0, |set| set.notam.elsewhere);
    if count > 0 {
        eprintln!("NOTAM OF AREAS NOT CARRIED: {count}");
    }
    let count = set.map_or(0, |set| set.notam.at_another());
    if count > 0 {
        eprintln!("NOTAM NOT DRAWN OF OTHER FACILITIES: {count}");
    }
}

/// What the notices said since the last frame.
pub(crate) fn take_said(runtime: &mut RegionalRuntime) -> Vec<String> {
    crate::surveillance::surveillance_sua_mut(&mut runtime.surveillance)
        .map_or_else(Vec::new, |set| set.notam.take_said())
}

/// The records of what the watched folder has at the cutoff at `receipt_ns`, to be logged and
/// applied before it: none without a `NOTAM-DIR`. A live run never waits for the thread.
pub(crate) fn poll(
    runtime: &mut RegionalRuntime,
    receipt_ns: i64,
    log: Option<&Path>,
    wait: bool,
) -> Vec<LogInput> {
    let Some(book) = crate::surveillance::surveillance_sua_mut(&mut runtime.surveillance)
        .map(|set| &mut set.notam)
    else {
        return Vec::new();
    };
    let Some(dir) = book.dir.clone() else {
        return Vec::new();
    };
    let watch = book.watch.get_or_insert_with(|| {
        let store = log.map(|log| {
            let mut name = log.as_os_str().to_owned();
            name.push(".notam");
            PathBuf::from(name)
        });
        let watch = crate::metar_watch::spawn("oa-notam-reader", dir, store, wait);
        Arc::new(Mutex::new(watch))
    });
    let events = watch
        .lock()
        .map_or_else(|_| Vec::new(), |mut watch| watch.before_cutoff(receipt_ns));
    events
        .into_iter()
        .map(|event| {
            LogInput::Notam(match event {
                FileEvent::File {
                    size,
                    sha256,
                    stored,
                    found,
                } => NotamRecord::File {
                    size,
                    sha256,
                    stored,
                    received_s: receipt_ns.div_euclid(1_000_000_000),
                    found,
                },
                FileEvent::Trouble(trouble, on) => NotamRecord::Trouble { trouble, on },
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "notam_sua_tests.rs"]
mod tests;
