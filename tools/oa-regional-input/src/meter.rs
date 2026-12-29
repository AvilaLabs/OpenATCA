//! The meter times one section of the FAA's metering publication (TBFM) gives a flight, as a row of
//! the normalized input. Class: shell (B3).
//!
//! The publication sends changes: a row carries what its section says and nothing else. It names
//! the flight by the names the publication itself uses, and the session joins them to its flights.
//! `sta` and `eta` are both times at the route's scheduling fix, never at another point.

use crate::input::{optional_field, part, InputError};
use oa_tbfm::rows::{change, pt, sch_flag, section};
use oa_tbfm::{is_cleared, name_str, sch_get, Field, Row, NO_TIME};

/// The row did not say this time.
pub const TIME_NOT_SENT: i64 = 0;
/// The row sent this time empty: the publication takes it back.
pub const TIME_CLEARED: i64 = -1;

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterChange {
    /// Sets what it carries for the flight at its meter fix.
    Set,
    /// Takes away the flight's times at one meter fix, as one centre gave them.
    DeleteFix,
    /// Takes away all the flight's times, as one centre gave them.
    DeleteFlight,
}

/// Whether the publication says the scheduled time is frozen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frozen {
    #[default]
    NotStated,
    No,
    Yes,
}

/// One row. A name the section does not give is all zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meter {
    /// The centre whose metering said it.
    pub source: [u8; 4],
    pub change: MeterChange,
    /// The flight-plan identifier (the publication's `gufi`).
    pub plan_id: [u8; 12],
    pub callsign: [u8; 8],
    pub departure: [u8; 4],
    pub arrival: [u8; 4],
    /// The meter fix the section is about.
    pub fix: [u8; 8],
    /// The route's scheduling fix.
    pub scheduling_fix: [u8; 8],
    /// Unix seconds at the scheduling fix, or [`TIME_NOT_SENT`] or [`TIME_CLEARED`].
    pub sta_s: i64,
    pub eta_s: i64,
    pub frozen: Frozen,
}

fn time(word: &str) -> Result<i64, InputError> {
    match word {
        "-" => Ok(TIME_NOT_SENT),
        "CLEAR" => Ok(TIME_CLEARED),
        _ => match word.parse::<i64>() {
            Ok(seconds) if seconds > 0 && !oa_sealed::in_sealed_window(nanos(seconds)) => {
                Ok(seconds)
            }
            _ => Err(InputError::InvalidInteger),
        },
    }
}

fn nanos(seconds: i64) -> i64 {
    seconds.saturating_mul(1_000_000_000)
}

/// The twenty words of a `METER` row, the eleven of its own after the centre of the session's:
/// `source change plan callsign departure arrival fix scheduling-fix sta eta frozen`.
pub(crate) fn parse(parts: &[&str]) -> Result<Meter, InputError> {
    if parts.len() != 20 {
        return Err(InputError::BadFieldCount);
    }
    let word = |index| part(parts, index);
    let change = match word(10)? {
        "SET" => MeterChange::Set,
        "DEL_FIX" => MeterChange::DeleteFix,
        "DEL_FLIGHT" => MeterChange::DeleteFlight,
        _ => return Err(InputError::InvalidOperation),
    };
    let frozen = match word(19)? {
        "-" => Frozen::NotStated,
        "NO" => Frozen::No,
        "YES" => Frozen::Yes,
        _ => return Err(InputError::InvalidOperation),
    };
    Ok(Meter {
        source: optional_field(word(9)?)?,
        change,
        plan_id: optional_field(word(11)?)?,
        callsign: optional_field(word(12)?)?,
        departure: optional_field(word(13)?)?,
        arrival: optional_field(word(14)?)?,
        fix: optional_field(word(15)?)?,
        scheduling_fix: optional_field(word(16)?)?,
        sta_s: time(word(17)?)?,
        eta_s: time(word(18)?)?,
        frozen,
    })
}

fn said(row: &Row, point: usize, times: &[i64], field: Field) -> i64 {
    match times.get(point).copied() {
        _ if is_cleared(row.cleared, field) => TIME_CLEARED,
        Some(ms) if ms != NO_TIME => ms / 1_000,
        _ => TIME_NOT_SENT,
    }
}

/// The meter row one section of a decoded publication message is, if it says anything the session
/// holds: its times are those at the scheduling fix.
pub fn meter_of(row: &Row) -> Option<Meter> {
    let mut out = Meter {
        source: row.center,
        change: MeterChange::Set,
        plan_id: row.gufi,
        callsign: row.aid,
        departure: row.dap,
        arrival: row.apt,
        fix: row.mfx,
        scheduling_fix: [0; 8],
        sta_s: TIME_NOT_SENT,
        eta_s: TIME_NOT_SENT,
        frozen: Frozen::NotStated,
    };
    if row.air_type == change::DEL {
        (out.change, out.fix) = (MeterChange::DeleteFlight, [0; 8]);
        return Some(out);
    }
    match row.section {
        section::MRP if row.sect_type == change::DEL => {
            out.change = MeterChange::DeleteFix;
            return Some(out);
        }
        section::MRP => out.scheduling_fix = row.sfx,
        section::ETA => out.eta_s = said(row, pt::SFX, &row.eta_ms, Field::EtaSfx),
        section::STA => out.sta_s = said(row, pt::SFX, &row.sta_ms, Field::StaSfx),
        section::SCH => {
            out.frozen = match sch_get(row.sch, sch_flag::SFZ) {
                sch_flag::YES => Frozen::Yes,
                sch_flag::NO => Frozen::No,
                _ => Frozen::NotStated,
            };
        }
        _ => return None,
    }
    let nothing = out.sta_s == TIME_NOT_SENT
        && out.eta_s == TIME_NOT_SENT
        && out.frozen == Frozen::NotStated
        && out.scheduling_fix == [0; 8];
    (!nothing).then_some(out)
}

/// `meter` as the line of the normalized input that [`parse`] reads, for the session of `centre`.
pub fn meter_line(
    meter: &Meter,
    receipt_ns: i64,
    source_ns: i64,
    sequence: u64,
    centre: &str,
) -> String {
    let mut line = format!(
        "v1\t{receipt_ns}\t{source_ns}\t{sequence}\tFLIGHT\t{:032}\t000000\t{centre}\tMETER",
        0
    );
    append_words(&mut line, meter);
    line
}

/// The words of a `METER` row that are its own, each after a tab.
pub(crate) fn append_words(line: &mut String, meter: &Meter) {
    let name = |bytes: &[u8]| match name_str(bytes) {
        "" => "-".to_string(),
        name => name.to_string(),
    };
    let time = |seconds: i64| match seconds {
        TIME_NOT_SENT => "-".to_string(),
        TIME_CLEARED => "CLEAR".to_string(),
        seconds => seconds.to_string(),
    };
    let change = match meter.change {
        MeterChange::Set => "SET",
        MeterChange::DeleteFix => "DEL_FIX",
        MeterChange::DeleteFlight => "DEL_FLIGHT",
    };
    let frozen = match meter.frozen {
        Frozen::NotStated => "-",
        Frozen::No => "NO",
        Frozen::Yes => "YES",
    };
    let words = [
        name(&meter.source),
        change.to_string(),
        name(&meter.plan_id),
        name(&meter.callsign),
        name(&meter.departure),
        name(&meter.arrival),
        name(&meter.fix),
        name(&meter.scheduling_fix),
        time(meter.sta_s),
        time(meter.eta_s),
        frozen.to_string(),
    ];
    for word in words {
        line.push('\t');
        line.push_str(&word);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    // Derivation: each section gives only what it says, at the scheduling fix and in whole
    // seconds; an element sent empty takes its time back; the line reads back as the same row.
    // REQ: OA-REG-159
    #[test]
    fn a_section_of_the_publication_is_the_row_that_says_what_it_says() {
        let mut row = oa_tbfm::BLANK_ROW;
        row.air_type = change::AMD;
        row.section = section::STA;
        (row.center, row.aid, row.mfx) = (*b"ZAU\0", *b"AAA7\0\0\0\0", *b"FIXAA\0\0\0");
        row.sta_ms = [NO_TIME; pt::COUNT];
        row.sta_ms[pt::SFX] = 5_000_999;
        row.sta_ms[pt::MFX] = 9_000_000;
        let meter = meter_of(&row).expect("a time");
        assert_eq!((meter.sta_s, meter.eta_s), (5_000, TIME_NOT_SENT));
        let line = meter_line(&meter, 7, 7, 1, "ZAU1");
        let event = crate::input::parse_event_line(&line).expect("row");
        assert_eq!(event.kind, crate::input::EventKind::Meter(meter));
        row.cleared = 1 << (Field::StaSfx as u32);
        assert_eq!(meter_of(&row).map(|m| m.sta_s), Some(TIME_CLEARED));
        (row.cleared, row.sta_ms) = (0, [NO_TIME; pt::COUNT]);
        assert_eq!(meter_of(&row), None);
        row.air_type = change::DEL;
        assert_eq!(
            meter_of(&row).map(|m| m.change),
            Some(MeterChange::DeleteFlight)
        );
    }
}
