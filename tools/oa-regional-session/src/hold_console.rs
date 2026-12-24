//! Console grammar for holds (shell). The line is read into plain data here; the session resolves
//! the selected flight, the clock and the version (`crate::operator`) and takes the command on its
//! audit chain (`crate::holds`).
//!
//! ```text
//! HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S [ALT=5000] [EFC=1230]
//! HOLD AMEND FIX=KUBBS CRS=270 TURN=R LEG=2.5NM [ALT=5000] [EFC=1230]
//! HOLD EFC 1230
//! HOLD NOEFC
//! HOLD CANCEL
//! HOLDS
//! HOLDS FIX=KUBBS
//! ```
//!
//! The first four act on the selected flight. `FIX` is one to eight capital letters or digits,
//! `CRS` the inbound course, 1 to 360, `TURN` is `R` or `L`, `LEG` is whole seconds (`60S`) or
//! nautical miles to one decimal place (`2.5NM`), `ALT` is whole feet. `HHMM` is a time of day on
//! the session clock, never the wall clock, and the next such time ahead of the session clock is
//! taken.

use oa_hold::{FixId, Leg, Turn};

/// A time of day, as typed.
// A7.2: cold struct, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HhMm {
    pub hour: u8,
    pub minute: u8,
}

/// The fields of an entry or amendment, as typed.
// A7.2: cold struct, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleFields {
    pub fix: FixId,
    pub course_deg: u16,
    pub turn: Turn,
    pub leg: Leg,
    pub altitude_ft: Option<i32>,
    pub efc: Option<HhMm>,
}

/// One console hold command.
// A7.2: cold enum, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldAction {
    Enter(ConsoleFields),
    Amend(ConsoleFields),
    Efc(HhMm),
    NoEfc,
    Cancel,
    /// Every hold, by the due order.
    List,
    /// The holds at one fix, lowest altitude first.
    Stack(FixId),
}

/// The hold command in `fields` (the line split on white space), or `None` when the first field
/// is not `HOLD` or `HOLDS`.
pub fn parse_hold(fields: &[&str]) -> Option<Result<HoldAction, String>> {
    let (verb, rest) = fields.split_first()?;
    match *verb {
        "HOLD" => Some(parse_hold_fields(rest)),
        "HOLDS" => Some(parse_holds(rest)),
        _ => None,
    }
}

/// The console row's name of a hold entry.
pub(crate) fn hold_label(request: &crate::holds::HoldRequest) -> String {
    use crate::holds::HoldRequest;
    match request {
        HoldRequest::Enter { fields, .. } => {
            format!("HOLD {}", crate::holds::fix_text(&fields.fix))
        }
        HoldRequest::Amend { fields, .. } => {
            format!("HOLD AMEND {}", crate::holds::fix_text(&fields.fix))
        }
        HoldRequest::ReviseEfc { .. } => "HOLD EFC".into(),
        HoldRequest::WithdrawEfc { .. } => "HOLD NOEFC".into(),
        HoldRequest::Cancel { .. } => "HOLD CANCEL".into(),
    }
}

fn parse_holds(rest: &[&str]) -> Result<HoldAction, String> {
    match rest {
        [] => Ok(HoldAction::List),
        [fix] => Ok(HoldAction::Stack(parse_fix(
            fix.strip_prefix("FIX=")
                .ok_or("HOLDS takes no argument or FIX=name")?,
        )?)),
        _ => Err("HOLDS takes no argument or FIX=name".into()),
    }
}

fn parse_hold_fields(rest: &[&str]) -> Result<HoldAction, String> {
    match rest {
        ["CANCEL"] => Ok(HoldAction::Cancel),
        ["NOEFC"] => Ok(HoldAction::NoEfc),
        ["EFC", time] => Ok(HoldAction::Efc(parse_hhmm(time)?)),
        ["AMEND", tail @ ..] => Ok(HoldAction::Amend(parse_entry(tail)?)),
        [] => Err("HOLD requires FIX CRS TURN LEG, or AMEND, EFC, NOEFC or CANCEL".into()),
        tail => Ok(HoldAction::Enter(parse_entry(tail)?)),
    }
}

/// A fix: one to eight capital letters or digits, in the eight-byte form, zero filled.
pub fn parse_fix(text: &str) -> Result<FixId, String> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 8
        || !bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err("FIX is one to eight capital letters or digits".into());
    }
    let mut fix = [0u8; 8];
    for (slot, byte) in fix.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(fix)
}

fn parse_hhmm(text: &str) -> Result<HhMm, String> {
    let bytes = text.as_bytes();
    if bytes.len() != 4 || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(HHMM_TEXT.to_owned());
    }
    let digit = |i: usize| bytes.get(i).map_or(0, |b| b - b'0');
    check_hhmm(digit(0) * 10 + digit(1), digit(2) * 10 + digit(3))
}

/// The refusal for a time that is not four digits HHMM.
const HHMM_TEXT: &str = "a time is four digits HHMM, 0000 to 2359";

/// The rule for a time of day, whether read from typed text or carried in a request.
pub(crate) fn check_hhmm(hour: u8, minute: u8) -> Result<HhMm, String> {
    if hour > 23 || minute > 59 {
        return Err(HHMM_TEXT.to_owned());
    }
    Ok(HhMm { hour, minute })
}

/// The rule for a course, whether read from typed text or carried in a request.
pub(crate) fn check_course(degrees: u32) -> Result<u16, String> {
    u16::try_from(degrees)
        .ok()
        .filter(|c| (1..=360).contains(c))
        .ok_or_else(|| "CRS is a whole number of degrees, 1 to 360".to_owned())
}

/// The turn a code names (0 right, 1 left; the letters R and L read to the same codes).
pub(crate) fn turn_from_code(code: u8) -> Result<Turn, String> {
    match code {
        0 => Ok(Turn::Right),
        1 => Ok(Turn::Left),
        _ => Err("TURN is R or L".into()),
    }
}

/// The leg a kind code (0 seconds, 1 tenths of a mile) and value name.
pub(crate) fn leg_from_code(kind: u8, value: u16) -> Result<Leg, String> {
    match kind {
        0 => Ok(Leg::TimeS(value)),
        1 => Ok(Leg::DistanceTenthNm(value)),
        _ => Err(LEG_TEXT.into()),
    }
}

/// The refusal for a leg that is not whole seconds or miles to a tenth.
const LEG_TEXT: &str = "LEG is whole seconds like 60S or miles like 2.5NM";

fn parse_leg(text: &str) -> Result<Leg, String> {
    let bad = || LEG_TEXT.to_owned();
    if let Some(seconds) = text.strip_suffix('S') {
        let value = seconds.parse::<u16>().map_err(|_| bad())?;
        return leg_from_code(0, value);
    }
    let miles = text.strip_suffix("NM").ok_or_else(bad)?;
    let (whole, tenth) = match miles.split_once('.') {
        Some((whole, tenth)) if tenth.len() == 1 => (whole, tenth),
        Some(_) => return Err(bad()),
        None => (miles, "0"),
    };
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let tenths = whole
        .parse::<u16>()
        .ok()
        .and_then(|w| w.checked_mul(10))
        .and_then(|w| w.checked_add(u16::from(tenth.bytes().next()?.checked_sub(b'0')?)))
        .ok_or_else(bad)?;
    leg_from_code(1, tenths)
}

/// The `KEY=value` words of an entry. Each of FIX, CRS, TURN and LEG is required once; ALT and EFC
/// are optional once. An unknown or repeated word refuses the line.
fn parse_entry(words: &[&str]) -> Result<ConsoleFields, String> {
    let (mut fix, mut course, mut turn, mut leg) = (None, None, None, None);
    let (mut altitude, mut efc) = (None, None);
    for word in words {
        let (key, value) = word
            .split_once('=')
            .ok_or("HOLD words are KEY=value: FIX CRS TURN LEG ALT EFC")?;
        let repeated = || format!("HOLD {key} is given twice");
        match key {
            "FIX" if fix.is_none() => fix = Some(parse_fix(value)?),
            "CRS" if course.is_none() => {
                // Text that is no number is read as 0, which the rule refuses by the same text.
                course = Some(check_course(value.parse::<u32>().unwrap_or(0))?)
            }
            "TURN" if turn.is_none() => {
                turn = Some(turn_from_code(match value {
                    "R" => 0,
                    "L" => 1,
                    _ => u8::MAX,
                })?)
            }
            "LEG" if leg.is_none() => leg = Some(parse_leg(value)?),
            "ALT" if altitude.is_none() => {
                altitude = Some(
                    value
                        .parse::<i32>()
                        .map_err(|_| "ALT is whole feet".to_owned())?,
                )
            }
            "EFC" if efc.is_none() => efc = Some(parse_hhmm(value)?),
            "FIX" | "CRS" | "TURN" | "LEG" | "ALT" | "EFC" => return Err(repeated()),
            _ => return Err("HOLD words are FIX CRS TURN LEG ALT EFC".into()),
        }
    }
    let missing = |name: &str| format!("HOLD requires {name}");
    Ok(ConsoleFields {
        fix: fix.ok_or_else(|| missing("FIX"))?,
        course_deg: course.ok_or_else(|| missing("CRS"))?,
        turn: turn.ok_or_else(|| missing("TURN"))?,
        leg: leg.ok_or_else(|| missing("LEG"))?,
        altitude_ft: altitude,
        efc,
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    fn parse(line: &str) -> Result<HoldAction, String> {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        parse_hold(&fields).expect("a hold verb")
    }

    // REQ: OA-FLT-061
    #[test]
    fn every_hold_form_reads_into_its_fields() {
        let HoldAction::Enter(e) =
            parse("HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S ALT=5000 EFC=1230").unwrap()
        else {
            panic!("an entry");
        };
        assert_eq!(e.fix, *b"KUBBS\0\0\0");
        assert_eq!(
            (e.course_deg, e.turn, e.leg, e.altitude_ft),
            (270, Turn::Right, Leg::TimeS(60), Some(5000))
        );
        assert_eq!(
            e.efc,
            Some(HhMm {
                hour: 12,
                minute: 30
            })
        );
        let HoldAction::Amend(a) = parse("HOLD AMEND FIX=A1 CRS=1 TURN=L LEG=2.5NM").unwrap()
        else {
            panic!("an amendment");
        };
        assert_eq!(
            (a.course_deg, a.turn, a.leg, a.altitude_ft, a.efc),
            (1, Turn::Left, Leg::DistanceTenthNm(25), None, None)
        );
        assert_eq!(
            parse("HOLD EFC 0000").unwrap(),
            HoldAction::Efc(HhMm { hour: 0, minute: 0 })
        );
        assert_eq!(parse("HOLD NOEFC").unwrap(), HoldAction::NoEfc);
        assert_eq!(parse("HOLD CANCEL").unwrap(), HoldAction::Cancel);
        assert_eq!(parse("HOLDS").unwrap(), HoldAction::List);
        assert_eq!(
            parse("HOLDS FIX=KUBBS").unwrap(),
            HoldAction::Stack(*b"KUBBS\0\0\0")
        );
        assert!(parse_hold(&["NEXT"]).is_none());
    }

    // Derivation: each line below is one fault from a good entry, at the edge of its limit: a
    // course of 361 and 0, a time of 2400 and 1260, a fix of nine characters and a lower case one,
    // a leg of 65536 seconds and one of two decimals, a word repeated, a word missing, a word the
    // grammar does not have.
    // REQ: OA-FLT-061
    #[test]
    fn each_fault_in_a_hold_line_is_refused_with_its_reason() {
        let bad = [
            (
                "HOLD FIX=KUBBS CRS=361 TURN=R LEG=60S",
                "CRS is a whole number of degrees, 1 to 360",
            ),
            (
                "HOLD FIX=KUBBS CRS=0 TURN=R LEG=60S",
                "CRS is a whole number of degrees, 1 to 360",
            ),
            ("HOLD EFC 2400", "a time is four digits HHMM, 0000 to 2359"),
            ("HOLD EFC 1260", "a time is four digits HHMM, 0000 to 2359"),
            ("HOLD EFC 123", "a time is four digits HHMM, 0000 to 2359"),
            (
                "HOLD FIX=ABCDEFGHI CRS=1 TURN=R LEG=60S",
                "FIX is one to eight capital letters or digits",
            ),
            (
                "HOLD FIX=kubbs CRS=1 TURN=R LEG=60S",
                "FIX is one to eight capital letters or digits",
            ),
            (
                "HOLD FIX=K CRS=1 TURN=R LEG=65536S",
                "LEG is whole seconds like 60S or miles like 2.5NM",
            ),
            (
                "HOLD FIX=K CRS=1 TURN=R LEG=2.55NM",
                "LEG is whole seconds like 60S or miles like 2.5NM",
            ),
            (
                "HOLD FIX=K CRS=1 TURN=R LEG=60",
                "LEG is whole seconds like 60S or miles like 2.5NM",
            ),
            ("HOLD FIX=K CRS=1 TURN=X LEG=60S", "TURN is R or L"),
            (
                "HOLD FIX=K FIX=K CRS=1 TURN=R LEG=60S",
                "HOLD FIX is given twice",
            ),
            ("HOLD FIX=K CRS=1 TURN=R", "HOLD requires LEG"),
            ("HOLD CRS=1 TURN=R LEG=60S", "HOLD requires FIX"),
            (
                "HOLD FIX=K CRS=1 TURN=R LEG=60S ROUTE=X",
                "HOLD words are FIX CRS TURN LEG ALT EFC",
            ),
            (
                "HOLD",
                "HOLD requires FIX CRS TURN LEG, or AMEND, EFC, NOEFC or CANCEL",
            ),
            ("HOLDS KUBBS", "HOLDS takes no argument or FIX=name"),
            (
                "HOLDS FIX=a",
                "FIX is one to eight capital letters or digits",
            ),
        ];
        for (line, reason) in bad {
            assert_eq!(parse(line).unwrap_err(), reason, "{line}");
        }
        // The edges that are accepted: 360 degrees, 2359, a fix of eight, 65535 seconds.
        assert!(parse("HOLD FIX=ABCD1234 CRS=360 TURN=L LEG=65535S EFC=2359").is_ok());
        assert!(parse("HOLD FIX=K CRS=1 TURN=R LEG=0.1NM").is_ok());
    }
}
