//! What legacy holds of each sector, as its feed states it, and what a cutover finds different in
//! what this system holds (OA-MIG-505). The statements are kept apart from the flight table and
//! nothing here is read as this system's own.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{Alt, ALT_BLOCK, ALT_NIL, ALT_NONE, ALT_SIMPLE, ALT_VFR, ALT_VFR_ON_TOP_PLUS};
use oa_sector_plan::{SectorId, MAX_SECTORS};

use super::{name_text, FlightFact, HandoffFact, OwnerFact};

/// The most flights a statement may hold. One over is refused whole.
pub const MAX_ROWS: usize = 256;
/// The oldest statement a cutover is judged on, in seconds of the session clock. The number is
/// this system's own.
pub const MAX_AGE_S: i64 = 30;
/// The most names the reason of a refusal lists; the rows after it name every one.
const REASON_NAMES: usize = 6;

/// One flight as legacy states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; at most `MAX_ROWS` a sector.
pub struct Row {
    pub callsign: [u8; 8],
    /// The beacon code as the number its octal digits make, 0 when legacy states none.
    pub code: u16,
    pub owner: [u8; 8],
    /// Where an open handoff goes, all zero when none is.
    pub handoff_to: [u8; 8],
    pub assigned: Alt,
}

/// Every flight legacy holds in one sector, at one second.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one a sector.
pub struct Statement {
    pub sector: SectorId,
    /// The second it was stated, Unix time.
    pub second: i64,
    pub rows: Vec<Row>,
}

/// Why the feed's text gave no statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    CutShort,
    BadRow,
    BadHeader,
    TooManyRows,
    LineTooLong,
    OutOfOrder,
    Ahead,
    Shortened,
    Unreadable,
    Stopped,
}

const WHYS: [(Why, &str); 10] = [
    (Why::CutShort, "IS CUT SHORT"),
    (Why::BadRow, "HAS A ROW THAT DOES NOT PARSE"),
    (Why::BadHeader, "HAS A FIRST LINE THAT DOES NOT PARSE"),
    (Why::TooManyRows, "HAS MORE ROWS THAN IS TAKEN"),
    (Why::LineTooLong, "HAS A LINE TOO LONG"),
    (Why::OutOfOrder, "IS OUT OF ORDER"),
    (Why::Ahead, "IS AHEAD OF THE CLOCK"),
    (Why::Shortened, "FILE WAS SHORTENED"),
    (Why::Unreadable, "FILE CANNOT BE READ"),
    (Why::Stopped, "READER HAS STOPPED"),
];

impl Why {
    /// What the row of a refusal says, with the line of the file it was found at.
    pub fn text(self, line: u32) -> String {
        let what = WHYS.iter().find(|(why, _)| *why == self);
        let what = what.map_or("IS NOT TAKEN", |(_, text)| text);
        format!("LEGACY STATEMENT {what}, LINE {line}; REPORT TO TECHNICIAN")
    }
}

/// The statements the session holds: the newest of each sector, and how many it refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: one per switch-over session, not a hot record, size guard waived
pub struct Held {
    statements: Vec<Statement>,
    pub refused: u64,
}

impl Held {
    pub fn of(&self, sector: &SectorId) -> Option<&Statement> {
        self.statements.iter().find(|s| s.sector == *sector)
    }

    /// Takes `statement` in place of the one of its sector, unless that one is as new, as when a
    /// session that goes on reads the file again.
    pub fn take(&mut self, statement: &Statement) {
        let room = self.statements.len() < MAX_SECTORS;
        let held = self
            .statements
            .iter_mut()
            .find(|s| s.sector == statement.sector);
        match held {
            Some(held) if held.second < statement.second => held.clone_from(statement),
            Some(_) => {}
            None if room => self.statements.push(statement.clone()),
            None => self.refused = self.refused.saturating_add(1),
        }
    }

    /// Why a cutover of `sector` at `time_ns` is refused, or `None` when legacy and this system
    /// hold the same, the differences in `accept` aside.
    pub(crate) fn stands_against(
        &self,
        sector: &SectorId,
        ours: &[FlightFact],
        accept: &[[u8; 8]],
        time_ns: i64,
    ) -> Option<String> {
        let name = name_text(sector);
        let Some(statement) = self.of(sector) else {
            return Some(format!("NO LEGACY STATEMENT FOR {name}"));
        };
        let age = (time_ns / 1_000_000_000).saturating_sub(statement.second);
        if age > MAX_AGE_S {
            return Some(format!(
                "LEGACY STATEMENT FOR {name} IS {age} S OLD, LIMIT {MAX_AGE_S} S"
            ));
        }
        let left: Vec<String> = differences(statement, ours)
            .into_iter()
            .filter(|d| !(d.acceptable && accept.contains(&d.name)))
            .map(|d| name_text(&d.name))
            .collect();
        if left.is_empty() {
            return None;
        }
        let shown: Vec<&str> = left.iter().take(REASON_NAMES).map(String::as_str).collect();
        let more = left.len().saturating_sub(shown.len());
        let rest = if more > 0 {
            format!(" AND {more} MORE")
        } else {
            String::new()
        };
        Some(format!(
            "{name} DIFFERS FROM LEGACY: {}{rest}",
            shown.join(" ")
        ))
    }

    /// Every difference of `sector`, a line each, with what may be done about it.
    pub(crate) fn lines(&self, sector: &SectorId, ours: &[FlightFact]) -> Vec<String> {
        let found = self.of(sector).map(|s| differences(s, ours));
        let line = |d: Difference| {
            let may = if d.acceptable {
                ""
            } else {
                " (CANNOT BE ACCEPTED)"
            };
            format!("{} {}{may}", name_text(&d.name), d.words)
        };
        found.into_iter().flatten().map(line).collect()
    }
}

/// One flight on which the two do not agree.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; made for one order.
pub(crate) struct Difference {
    /// The name `ACCEPT` takes: the callsign, or for a flight with none its address or code.
    pub name: [u8; 8],
    pub words: String,
    pub acceptable: bool,
}

fn difference(name: [u8; 8], words: impl Into<String>, acceptable: bool) -> Difference {
    Difference {
        name,
        words: words.into(),
        acceptable,
    }
}

const NO_CALLSIGN: &str = "(NO CALLSIGN) HERE, NOT ON LEGACY";
const NOT_TOLD_APART: &str = "TWO FLIGHTS OF THIS CALLSIGN, NOT TOLD APART";

/// The differences of the sector of `statement`: flights are matched by callsign and code both,
/// and one of the two matching alone is a difference of its own.
pub(crate) fn differences(statement: &Statement, ours: &[FlightFact]) -> Vec<Difference> {
    let live: Vec<&FlightFact> = ours.iter().filter(|f| !f.ended).collect();
    let mut matched = vec![false; live.len()];
    let mut found: Vec<Difference> = Vec::new();
    for row in &statement.rows {
        let called = |callsign: [u8; 8]| callsign == row.callsign;
        let twice = statement.rows.iter().filter(|r| called(r.callsign)).count() > 1;
        let mut same: Vec<usize> = (0..live.len())
            .filter(|at| live.get(*at).is_some_and(|f| called(f.callsign)))
            .collect();
        if twice || same.len() > 1 {
            same.iter()
                .for_each(|at| matched.get_mut(*at).into_iter().for_each(|m| *m = true));
            if !found.iter().any(|d| d.name == row.callsign) {
                found.push(difference(row.callsign, NOT_TOLD_APART, false));
            }
            continue;
        }
        let by_code = same.is_empty() && row.code != 0;
        if by_code {
            same.extend(
                (0..live.len()).find(|at| live.get(*at).is_some_and(|f| f.code == row.code)),
            );
        }
        let Some((flight, mark)) = same
            .first()
            .and_then(|at| Some((live.get(*at)?, matched.get_mut(*at)?)))
        else {
            found.push(difference(row.callsign, "ON LEGACY, NOT HERE", false));
            continue;
        };
        *mark = true;
        let mut words = Vec::new();
        if by_code {
            let here = name_text(&flight.callsign);
            words.push(format!(
                "CODE {:04o} IS {here} HERE, {} ON LEGACY",
                row.code,
                name_text(&row.callsign)
            ));
        } else if flight.code != row.code {
            let (here, there) = (code_text(flight.code), code_text(row.code));
            words.push(format!("CODE {here} HERE, {there} ON LEGACY"));
        }
        words.extend(held_differently(flight, row));
        if !words.is_empty() {
            found.push(difference(row.callsign, words.join(", "), true));
        }
    }
    for (flight, matched) in live.iter().zip(&matched) {
        let here = flight.owner == OwnerFact::Stated(statement.sector);
        if *matched || !here {
            continue;
        }
        let twice = live
            .iter()
            .filter(|f| f.callsign == flight.callsign)
            .count()
            > 1;
        found.push(match (flight.callsign, flight.code) {
            // Named by what its block shows, the address, or by its code.
            ([0, ..], code) => match (flight.ident, code) {
                ([0, ..], 0) => difference(*b"NOCALL\0\0", "HERE, NOT ON LEGACY", false),
                (ident, _) if ident != [0; 8] => difference(ident, NO_CALLSIGN, true),
                (_, code) => difference(octal_name(code), NO_CALLSIGN, true),
            },
            (callsign, _) if twice => difference(callsign, NOT_TOLD_APART, false),
            (callsign, _) => difference(callsign, "HERE, NOT ON LEGACY", true),
        });
    }
    found
}

fn octal_name(code: u16) -> [u8; 8] {
    let mut name = [0; 8];
    let digits = format!("{code:04o}");
    name.iter_mut()
        .zip(digits.bytes())
        .for_each(|(to, b)| *to = b);
    name
}

fn code_text(code: u16) -> String {
    match code {
        0 => "NONE".to_owned(),
        code => format!("{code:04o}"),
    }
}

fn unit_text(unit: [u8; 8]) -> String {
    match unit {
        [0, ..] => "NONE".to_owned(),
        unit => name_text(&unit),
    }
}

/// What the two say differently of a matched flight's owner, handoff and assigned altitude.
fn held_differently(flight: &FlightFact, row: &Row) -> Vec<String> {
    let mut words = Vec::new();
    match flight.owner {
        OwnerFact::Doubtful => words.push("OWNER IN DOUBT HERE".to_owned()),
        owner => {
            let here = match owner {
                OwnerFact::Stated(unit) => unit,
                _ => [0; 8],
            };
            if here != row.owner {
                let (here, there) = (unit_text(here), unit_text(row.owner));
                words.push(format!("OWNER {here} HERE, {there} ON LEGACY"));
            }
        }
    }
    match flight.handoff {
        HandoffFact::Doubtful => words.push("HANDOFF IN DOUBT HERE".to_owned()),
        handoff => {
            let here = match handoff {
                HandoffFact::Open { to } => to,
                _ => [0; 8],
            };
            if here != row.handoff_to {
                let (here, there) = (unit_text(here), unit_text(row.handoff_to));
                words.push(format!("HANDOFF TO {here} HERE, {there} ON LEGACY"));
            }
        }
    }
    let (here, there) = (altitude_text(flight.assigned), altitude_text(row.assigned));
    if here != there {
        words.push(format!("ASSIGNED {here} HERE, {there} ON LEGACY"));
    }
    words
}

/// An assigned altitude as a statement writes it.
fn altitude_text(altitude: Alt) -> String {
    match altitude.form {
        ALT_NONE | ALT_NIL => "NONE".to_owned(),
        ALT_SIMPLE => altitude.a_ft.to_string(),
        ALT_VFR => "VFR".to_owned(),
        ALT_VFR_ON_TOP_PLUS => format!("VFR/{}", altitude.a_ft),
        ALT_BLOCK => format!("{}B{}", altitude.a_ft, altitude.b_ft),
        _ => "AT A FIX".to_owned(),
    }
}

fn row_encode(row: &Row, enc: &mut Enc) {
    let Row {
        callsign,
        code,
        owner,
        handoff_to,
        assigned: Alt { form, a_ft, b_ft },
    } = row;
    enc.raw(callsign);
    enc.u16(*code);
    enc.raw(owner);
    enc.raw(handoff_to);
    enc.u8(*form);
    enc.i64(i64::from(*a_ft));
    enc.i64(i64::from(*b_ft));
}

fn feet(dec: &mut Dec<'_>) -> Result<i32, CodecError> {
    i32::try_from(dec.i64()?).map_err(|_| CodecError::BadValue("legacy altitude"))
}

pub(crate) fn statement_encode(statement: &Statement, enc: &mut Enc) {
    let Statement {
        sector,
        second,
        rows,
    } = statement;
    enc.raw(sector);
    enc.i64(*second);
    enc.usize(rows.len());
    rows.iter().for_each(|row| row_encode(row, enc));
}

pub(crate) fn statement_decode(dec: &mut Dec<'_>) -> Result<Statement, CodecError> {
    let (sector, second) = (dec.arr()?, dec.i64()?);
    let count = dec.usize()?;
    refuse_unless(count <= MAX_ROWS, "legacy.rows")?;
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        rows.push(Row {
            callsign: dec.arr()?,
            code: dec.u16()?,
            owner: dec.arr()?,
            handoff_to: dec.arr()?,
            assigned: Alt {
                form: dec.u8()?,
                a_ft: feet(dec)?,
                b_ft: feet(dec)?,
            },
        });
    }
    Ok(Statement {
        sector,
        second,
        rows,
    })
}

pub(crate) fn why_code(why: Why) -> u8 {
    let at = WHYS.iter().position(|(w, _)| *w == why);
    at.and_then(|at| u8::try_from(at).ok()).unwrap_or(u8::MAX)
}

pub(crate) fn why_of(code: u8) -> Result<Why, CodecError> {
    let found = WHYS.get(usize::from(code)).map(|(why, _)| *why);
    found.ok_or(CodecError::UnknownTag("legacy refusal", code))
}

pub(crate) fn held_encode(held: &Held, enc: &mut Enc) {
    let Held {
        statements,
        refused,
    } = held;
    enc.u64(*refused);
    enc.usize(statements.len());
    statements.iter().for_each(|s| statement_encode(s, enc));
}

pub(crate) fn held_decode(dec: &mut Dec<'_>) -> Result<Held, CodecError> {
    let refused = dec.u64()?;
    let count = dec.usize()?;
    refuse_unless(count <= MAX_SECTORS, "legacy.statements")?;
    let mut statements = Vec::with_capacity(count);
    for _ in 0..count {
        statements.push(statement_decode(dec)?);
    }
    Ok(Held {
        statements,
        refused,
    })
}

#[cfg(test)]
#[path = "legacy_tests.rs"]
mod tests;
