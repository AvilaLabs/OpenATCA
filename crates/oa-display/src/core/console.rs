//! The pure part of the console's entry grammar (**core**, B1, B2). The operated console
//! (`oa-regional-session`) and the browser demo read the same words through [`parse_console`]: the
//! selection, actor, flight-data intents, controller tools and alert-suppression entries. The
//! console keeps the entries that need its own state (conflict-alert control, holds, sectors,
//! sign-in, view and special use airspace) and `PREVIEW`, which recurses over a whole line. The
//! words and their refusals are exactly those the console had before the move (OA-DEMO-007).
//!
//! [`parse_demo`] adds three words that only the demo takes, `HEADING`, `SPEED` and `RESUME`
//! (OA-DEMO-004). They are OpenATCA words with no ERAM row, and the console refuses them as an
//! unknown entry, as before. It also reads `HO_OFFER` and `HO_ACCEPT` with the name of a neighbour
//! (`WEST`, `EAST`, `NORTH`, `SOUTH`); with a number they are the console's own entries.
//!
//! Nothing here reads a clock or a file; a line is plain ASCII and the result is plain `Copy` data.

use crate::core::ctl_tools::{Anchor, CtlCommand, CtlKind, MAX_HALO_TENTHS};
use crate::core::interaction::Intent;

/// The most bytes a demo entry line may hold (the console's own limit for ordinary entries).
pub const MAX_ENTRY_BYTES: usize = 128;

/// The refusal for a word the grammar does not hold.
pub const UNKNOWN_ENTRY: &str = "unknown or malformed console action";

/// One console entry that needs no console state to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum ConsoleAction {
    Next,
    Select(u32),
    Actor(u32),
    Intent(Intent),
    /// Reverse the last accepted entry.
    Undo,
    /// The second keystroke that confirms a pending take.
    Enter,
    /// A controller tool: range and bearing, halo, separation readout, trail length, quick look.
    Ctl(CtlCommand),
    /// Suppress conflict alert between the selected flight and this other one (one pair only).
    CaSuppress(u32),
    /// End the pair suppression with this id now.
    CaRestore(u32),
    Quit,
}

/// An entry only the demo takes: what the simulated pilot is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum PilotEntry {
    /// Fly this heading, degrees true, 0 to 359 (the word takes 1 to 360).
    Heading(u16),
    /// Fly this speed, knots.
    Speed(u16),
    /// Fly the present heading.
    Resume,
}

/// A neighbouring unit of the demo, named by the side of the sector it lies on. The demo's
/// handoffs are with these four, not with facility identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DemoUnit {
    West,
    East,
    North,
    South,
}

impl DemoUnit {
    /// The unit's name as typed and as shown.
    pub const fn name(self) -> &'static str {
        match self {
            Self::West => "WEST",
            Self::East => "EAST",
            Self::North => "NORTH",
            Self::South => "SOUTH",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "WEST" => Some(Self::West),
            "EAST" => Some(Self::East),
            "NORTH" => Some(Self::North),
            "SOUTH" => Some(Self::South),
            _ => None,
        }
    }
}

/// A handoff entry of the demo, which names its unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum HandoffEntry {
    /// `HO_OFFER unit`: offer the selected flight to the unit.
    Offer(DemoUnit),
    /// `HO_ACCEPT unit`: accept the flight the unit has offered.
    Accept(DemoUnit),
}

/// A demo line: a pilot entry, a handoff with a named neighbour or an ordinary console entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum DemoAction {
    Pilot(PilotEntry),
    Handoff(HandoffEntry),
    Console(ConsoleAction),
}

/// Lowest speed the `SPEED` word takes, knots.
pub const SPEED_MIN_KT: u16 = 100;
/// Highest speed the `SPEED` word takes, knots.
pub const SPEED_MAX_KT: u16 = 500;

/// Reads the words of a line that the console grammar holds and needs no console state for.
/// `fields` are the white-space separated words of one line.
pub fn parse_console(fields: &[&str]) -> Result<ConsoleAction, String> {
    match fields {
        ["NEXT"] => Ok(ConsoleAction::Next),
        ["QUIT"] => Ok(ConsoleAction::Quit),
        ["UNDO"] => Ok(ConsoleAction::Undo),
        ["ENTER"] => Ok(ConsoleAction::Enter),
        ["SELECT", address] => {
            let address = address.strip_prefix("0x").unwrap_or(address);
            let parsed = u32::from_str_radix(address, 16)
                .map_err(|_| "invalid hexadecimal address; check the id")?;
            if parsed == 0 || parsed > 0x01ff_ffff {
                return Err("SELECT requires a positive full address".into());
            }
            Ok(ConsoleAction::Select(parsed))
        }
        ["CA_SUPPRESS", address] => {
            let address = address.strip_prefix("0x").unwrap_or(address);
            let parsed = u32::from_str_radix(address, 16)
                .map_err(|_| "invalid hexadecimal address; check the id")?;
            if parsed == 0 || parsed > 0x01ff_ffff {
                return Err("CA_SUPPRESS requires a positive full address".into());
            }
            Ok(ConsoleAction::CaSuppress(parsed))
        }
        ["CA_RESTORE", id] => Ok(ConsoleAction::CaRestore(
            id.parse::<u32>()
                .map_err(|_| "CA_RESTORE requires a suppression number")?,
        )),
        ["ACTOR", unit] => {
            let parsed = unit.parse::<u32>().map_err(|_| "ACTOR must be 1 or 2")?;
            if !(1..=2).contains(&parsed) {
                return Err("ACTOR must be 1 or 2".into());
            }
            Ok(ConsoleAction::Actor(parsed))
        }
        ["RBL", a, b] => Ok(ConsoleAction::Ctl(CtlCommand::Line(
            parse_anchor(a)?,
            parse_anchor(b)?,
        ))),
        ["HALO", address, nm] => Ok(ConsoleAction::Ctl(CtlCommand::Halo(
            parse_address(address, "HALO")?,
            parse_tenths(nm)?,
        ))),
        ["SEP", a, b] => Ok(ConsoleAction::Ctl(CtlCommand::Sep(
            parse_address(a, "SEP")?,
            parse_address(b, "SEP")?,
        ))),
        ["TRAIL", n] => Ok(ConsoleAction::Ctl(CtlCommand::Trail(
            n.parse::<u8>().map_err(|_| "TRAIL must be 0 to 10")?,
        ))),
        ["LOOK", name] => Ok(ConsoleAction::Ctl(CtlCommand::Look(parse_unit_name(name)?))),
        ["CLEAR", kind] => Ok(ConsoleAction::Ctl(CtlCommand::Clear(match *kind {
            "RBL" => CtlKind::Lines,
            "HALO" => CtlKind::Halos,
            "SEP" => CtlKind::Seps,
            "LOOK" => CtlKind::Looks,
            "ALL" => CtlKind::All,
            _ => return Err("CLEAR takes RBL, HALO, SEP, LOOK or ALL".into()),
        }))),
        ["ASSIGNED", feet] => Ok(ConsoleAction::Intent(Intent::SetAssignedAltitude(
            feet.parse::<i32>()
                .map_err(|_| "ASSIGNED requires integer feet")?,
        ))),
        ["UNASSIGNED"] => Ok(ConsoleAction::Intent(Intent::ClearAssignedAltitude)),
        ["INTERIM", feet] => Ok(ConsoleAction::Intent(Intent::SetInterimAltitude(
            feet.parse::<i32>()
                .map_err(|_| "INTERIM requires integer feet")?,
        ))),
        ["CLEAR_INTERIM"] => Ok(ConsoleAction::Intent(Intent::ClearInterimAltitude)),
        ["HO_OFFER", unit] => Ok(ConsoleAction::Intent(Intent::OfferHandoff(parse_unit(
            unit,
        )?))),
        ["HO_ACCEPT", unit] => Ok(ConsoleAction::Intent(Intent::AcceptHandoff(parse_unit(
            unit,
        )?))),
        ["HO_TAKE", unit] => Ok(ConsoleAction::Intent(Intent::TakeHandoff(parse_unit(
            unit,
        )?))),
        ["HO_CANCEL", unit] => Ok(ConsoleAction::Intent(Intent::CancelHandoff(parse_unit(
            unit,
        )?))),
        ["PO_REQUEST", unit] => Ok(ConsoleAction::Intent(Intent::RequestPointOut(parse_unit(
            unit,
        )?))),
        ["PO_APPROVE", unit] => Ok(ConsoleAction::Intent(Intent::ApprovePointOut(parse_unit(
            unit,
        )?))),
        ["PO_REFUSE", unit] => Ok(ConsoleAction::Intent(Intent::RefusePointOut(parse_unit(
            unit,
        )?))),
        ["PO_CANCEL", unit] => Ok(ConsoleAction::Intent(Intent::CancelPointOut(parse_unit(
            unit,
        )?))),
        _ => Err(UNKNOWN_ENTRY.into()),
    }
}

/// Reads one demo line: the pilot words first, then the console grammar. The line is refused
/// unless it is at most [`MAX_ENTRY_BYTES`] printable ASCII bytes.
pub fn parse_demo(line: &str) -> Result<DemoAction, String> {
    if line.len() > MAX_ENTRY_BYTES
        || !line.is_ascii()
        || line.bytes().any(|b| b.is_ascii_control() && b != b'\t')
    {
        return Err(format!(
            "entry must be at most {MAX_ENTRY_BYTES} printable ASCII bytes"
        ));
    }
    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
    if let [word @ ("HO_OFFER" | "HO_ACCEPT"), name] = fields.as_slice() {
        match (DemoUnit::parse(name), *word) {
            (Some(unit), "HO_OFFER") => return Ok(DemoAction::Handoff(HandoffEntry::Offer(unit))),
            (Some(unit), _) => return Ok(DemoAction::Handoff(HandoffEntry::Accept(unit))),
            // A number is the console's own entry and is read as it always was; anything else is
            // not a neighbour and is refused here, in the demo's words.
            (None, _) if !digits_only(name) => return Err(HANDOFF_UNIT_REFUSAL.into()),
            (None, _) => {}
        }
    }
    match fields.as_slice() {
        ["HEADING", degrees] => {
            let n = digits(degrees, 3)
                .filter(|n| (1..=360).contains(n))
                .ok_or("HEADING requires 1 to 360 degrees")?;
            Ok(DemoAction::Pilot(PilotEntry::Heading(n % 360)))
        }
        ["HEADING", ..] => Err("HEADING requires 1 to 360 degrees".into()),
        ["SPEED", knots] => {
            let n = digits(knots, 3)
                .filter(|n| (SPEED_MIN_KT..=SPEED_MAX_KT).contains(n))
                .ok_or("SPEED requires 100 to 500 knots")?;
            Ok(DemoAction::Pilot(PilotEntry::Speed(n)))
        }
        ["SPEED", ..] => Err("SPEED requires 100 to 500 knots".into()),
        ["RESUME"] => Ok(DemoAction::Pilot(PilotEntry::Resume)),
        ["RESUME", ..] => Err("RESUME takes no argument".into()),
        other => parse_console(other).map(DemoAction::Console),
    }
}

/// The refusal of a demo handoff entry whose unit is neither a number nor a neighbour. The engine
/// writes it after `REFUSED: `.
pub const HANDOFF_UNIT_REFUSAL: &str = "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH";

/// One or more ASCII digits and nothing else.
fn digits_only(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A run of at most `max_len` ASCII digits and nothing else (no sign, no space), as a number.
fn digits(text: &str, max_len: usize) -> Option<u16> {
    if text.is_empty() || text.len() > max_len || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok()
}

/// A positive full hexadecimal aircraft address (24 bits and the non-ICAO flag).
pub fn parse_address(text: &str, verb: &str) -> Result<u32, String> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    match u32::from_str_radix(text, 16) {
        Ok(a) if a != 0 && a <= 0x01ff_ffff => Ok(a),
        _ => Err(format!(
            "{verb} requires a positive full hexadecimal address"
        )),
    }
}

/// A target address, or a fixed point as `lat,lon` in decimal degrees.
fn parse_anchor(text: &str) -> Result<Anchor, String> {
    let Some((lat, lon)) = text.split_once(',') else {
        return Ok(Anchor::Target(parse_address(text, "RBL")?));
    };
    let bad = || "RBL point must be lat,lon in decimal degrees".to_owned();
    let (lat_e7, lon_e7) = (
        parse_degrees_e7(lat, 90).ok_or_else(bad)?,
        parse_degrees_e7(lon, 180).ok_or_else(bad)?,
    );
    Ok(Anchor::Point { lat_e7, lon_e7 })
}

/// Decimal degrees as 1e-7 degree, by integer arithmetic (no float is read): an optional sign, at
/// least one digit, and up to seven fraction digits; no more than `limit` degrees.
pub fn parse_degrees_e7(text: &str, limit: i32) -> Option<i32> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 7
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.parse::<i32>().ok()?;
    let mut fraction = 0i32;
    for (i, b) in frac.bytes().enumerate() {
        let place = 10i32.pow(6 - u32::try_from(i).ok()?);
        fraction += i32::from(b - b'0') * place;
    }
    let value = whole.checked_mul(10_000_000)?.checked_add(fraction)?;
    (value <= limit.checked_mul(10_000_000)?).then_some(if negative { -value } else { value })
}

/// A halo radius in nautical miles, to 0.1, as tenths.
fn parse_tenths(text: &str) -> Result<u16, String> {
    let bad = || format!("HALO radius must be 0.1 to {} NM", MAX_HALO_TENTHS / 10);
    let (whole, frac) = text.split_once('.').unwrap_or((text, "0"));
    let digit = match frac.as_bytes() {
        [d] if d.is_ascii_digit() => u16::from(d - b'0'),
        _ => return Err(bad()),
    };
    let whole = whole.parse::<u16>().map_err(|_| bad())?;
    let tenths = whole
        .checked_mul(10)
        .and_then(|w| w.checked_add(digit))
        .ok_or_else(bad)?;
    if tenths == 0 || tenths > MAX_HALO_TENTHS {
        return Err(bad());
    }
    Ok(tenths)
}

/// A unit or sector name: one to eight uppercase letters or digits.
fn parse_unit_name(text: &str) -> Result<[u8; 8], String> {
    if text.is_empty()
        || text.len() > 8
        || !text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err("LOOK needs one to eight uppercase letters or digits".into());
    }
    let mut name = [0u8; 8];
    for (slot, b) in name.iter_mut().zip(text.bytes()) {
        *slot = b;
    }
    Ok(name)
}

fn parse_unit(text: &str) -> Result<u32, String> {
    let unit = text
        .parse::<u32>()
        .map_err(|_| "handoff unit must be 1 or 2")?;
    if !(1..=2).contains(&unit) {
        return Err("handoff unit must be 1 or 2".into());
    }
    Ok(unit)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn console(line: &str) -> Result<ConsoleAction, String> {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        parse_console(&fields)
    }

    fn pilot(line: &str) -> Result<DemoAction, String> {
        parse_demo(line)
    }

    // REQ: OA-DEMO-007
    #[test]
    fn the_console_words_read_as_the_console_read_them() {
        assert_eq!(console("NEXT"), Ok(ConsoleAction::Next));
        assert_eq!(console("QUIT"), Ok(ConsoleAction::Quit));
        assert_eq!(console("UNDO"), Ok(ConsoleAction::Undo));
        assert_eq!(console("ENTER"), Ok(ConsoleAction::Enter));
        assert_eq!(
            console("SELECT 0xA43B91"),
            Ok(ConsoleAction::Select(0xA4_3B91))
        );
        assert_eq!(
            console("SELECT 1ffffff"),
            Ok(ConsoleAction::Select(0x01ff_ffff))
        );
        assert_eq!(
            console("SELECT 2000000"),
            Err("SELECT requires a positive full address".into())
        );
        assert_eq!(
            console("SELECT 0"),
            Err("SELECT requires a positive full address".into())
        );
        assert_eq!(
            console("SELECT zz"),
            Err("invalid hexadecimal address; check the id".into())
        );
        assert_eq!(
            console("CA_SUPPRESS A5DCDE"),
            Ok(ConsoleAction::CaSuppress(0xA5_DCDE))
        );
        assert_eq!(
            console("CA_SUPPRESS 0"),
            Err("CA_SUPPRESS requires a positive full address".into())
        );
        assert_eq!(console("CA_RESTORE 7"), Ok(ConsoleAction::CaRestore(7)));
        assert_eq!(
            console("CA_RESTORE x"),
            Err("CA_RESTORE requires a suppression number".into())
        );
        assert_eq!(console("ACTOR 2"), Ok(ConsoleAction::Actor(2)));
        assert_eq!(console("ACTOR 3"), Err("ACTOR must be 1 or 2".into()));
        assert_eq!(console("ACTOR 0"), Err("ACTOR must be 1 or 2".into()));
    }

    // REQ: OA-DEMO-007
    #[test]
    fn the_flight_data_intents_read_as_the_console_read_them() {
        let intent = |line: &str| {
            console(line).map(|a| match a {
                ConsoleAction::Intent(i) => i,
                other => panic!("not an intent: {other:?}"),
            })
        };
        assert_eq!(
            intent("ASSIGNED 11000"),
            Ok(Intent::SetAssignedAltitude(11000))
        );
        assert_eq!(
            intent("ASSIGNED -100"),
            Ok(Intent::SetAssignedAltitude(-100))
        );
        assert_eq!(
            intent("ASSIGNED high"),
            Err("ASSIGNED requires integer feet".into())
        );
        assert_eq!(intent("UNASSIGNED"), Ok(Intent::ClearAssignedAltitude));
        assert_eq!(intent("INTERIM 9000"), Ok(Intent::SetInterimAltitude(9000)));
        assert_eq!(intent("CLEAR_INTERIM"), Ok(Intent::ClearInterimAltitude));
        assert_eq!(intent("HO_OFFER 1"), Ok(Intent::OfferHandoff(1)));
        assert_eq!(intent("HO_ACCEPT 2"), Ok(Intent::AcceptHandoff(2)));
        assert_eq!(intent("HO_TAKE 1"), Ok(Intent::TakeHandoff(1)));
        assert_eq!(intent("HO_CANCEL 2"), Ok(Intent::CancelHandoff(2)));
        assert_eq!(intent("PO_REQUEST 1"), Ok(Intent::RequestPointOut(1)));
        assert_eq!(intent("PO_APPROVE 2"), Ok(Intent::ApprovePointOut(2)));
        assert_eq!(intent("PO_REFUSE 1"), Ok(Intent::RefusePointOut(1)));
        assert_eq!(intent("PO_CANCEL 2"), Ok(Intent::CancelPointOut(2)));
        assert_eq!(
            intent("HO_OFFER 3"),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            intent("HO_OFFER 0"),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            intent("HO_OFFER x"),
            Err("handoff unit must be 1 or 2".into())
        );
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_handoff_names_its_neighbour_and_a_number_stays_the_consoles_own() {
        for (name, unit) in [
            ("WEST", DemoUnit::West),
            ("EAST", DemoUnit::East),
            ("NORTH", DemoUnit::North),
            ("SOUTH", DemoUnit::South),
        ] {
            assert_eq!(unit.name(), name);
            assert_eq!(
                pilot(&format!("HO_OFFER {name}")),
                Ok(DemoAction::Handoff(HandoffEntry::Offer(unit)))
            );
            assert_eq!(
                pilot(&format!("HO_ACCEPT {name}")),
                Ok(DemoAction::Handoff(HandoffEntry::Accept(unit)))
            );
        }
        // A number is the console's entry, as before; an unknown name, a lower-case name and other
        // handoff words are refused as the console refuses them.
        assert_eq!(
            pilot("HO_OFFER 1"),
            Ok(DemoAction::Console(ConsoleAction::Intent(
                Intent::OfferHandoff(1)
            )))
        );
        assert_eq!(
            pilot("HO_ACCEPT 2"),
            Ok(DemoAction::Console(ConsoleAction::Intent(
                Intent::AcceptHandoff(2)
            )))
        );
        for line in [
            "HO_OFFER MIDDLE",
            "HO_ACCEPT west",
            "HO_OFFER",
            "HO_ACCEPT WEST EAST",
        ] {
            assert!(pilot(line).is_err(), "{line}");
        }
        // In the demo a unit that is neither a number nor a neighbour is refused in the demo's words,
        // whichever way it is wrong; a number, which the console reads, is not.
        let refusal = Err("HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH".to_owned());
        for line in [
            "HO_OFFER MIDDLE",
            "HO_ACCEPT MIDDLE",
            "HO_OFFER west",
            "HO_ACCEPT West",
            "HO_OFFER -1",
            "HO_OFFER +1",
            "HO_OFFER 1.5",
            "HO_ACCEPT 1x",
            "HO_ACCEPT x1",
            "HO_OFFER 0x1",
            "HO_OFFER WESTT",
            "HO_OFFER WES",
            "HO_OFFER ,",
        ] {
            assert_eq!(pilot(line), refusal, "{line}");
        }
        // A number of any size is the console's entry, with the console's words.
        for line in [
            "HO_OFFER 0",
            "HO_OFFER 3",
            "HO_ACCEPT 99",
            "HO_OFFER 007",
            "HO_ACCEPT 123456789012",
        ] {
            assert!(
                !matches!(pilot(line), Err(ref e) if e == HANDOFF_UNIT_REFUSAL),
                "{line}"
            );
        }
        assert_eq!(
            pilot("HO_OFFER 3"),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            pilot("HO_ACCEPT 99"),
            Err("handoff unit must be 1 or 2".into())
        );
        // The product console's own reading and words are what they were, for a name as well.
        assert_eq!(
            parse_console(&["HO_OFFER", "MIDDLE"]),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            parse_console(&["HO_ACCEPT", "WEST"]),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            parse_console(&["HO_OFFER", "1"]),
            Ok(ConsoleAction::Intent(Intent::OfferHandoff(1)))
        );
        // Another word with a unit name is not a handoff.
        assert_eq!(
            pilot("HO_TAKE WEST"),
            Err("handoff unit must be 1 or 2".into())
        );
        assert_eq!(
            pilot("LOOK WEST").map(|a| matches!(a, DemoAction::Console(_))),
            Ok(true)
        );
    }

    // REQ: OA-DEMO-007
    #[test]
    fn the_controller_tools_read_as_the_console_read_them() {
        assert_eq!(
            console("RBL A5DCDE 10.5,-104.25"),
            Ok(ConsoleAction::Ctl(CtlCommand::Line(
                Anchor::Target(0xA5_DCDE),
                Anchor::Point {
                    lat_e7: 105_000_000,
                    lon_e7: -1_042_500_000
                }
            )))
        );
        assert_eq!(
            console("RBL A5DCDE 91,0"),
            Err("RBL point must be lat,lon in decimal degrees".into())
        );
        assert_eq!(
            console("HALO A43B91 2.5"),
            Ok(ConsoleAction::Ctl(CtlCommand::Halo(0xA4_3B91, 25)))
        );
        assert_eq!(
            console("HALO A43B91 0.0"),
            Err("HALO radius must be 0.1 to 100 NM".into())
        );
        assert_eq!(
            console("HALO A43B91 100.1"),
            Err("HALO radius must be 0.1 to 100 NM".into())
        );
        assert_eq!(
            console("SEP A43B91 A5DCDE"),
            Ok(ConsoleAction::Ctl(CtlCommand::Sep(0xA4_3B91, 0xA5_DCDE)))
        );
        assert_eq!(
            console("SEP A43B91 0"),
            Err("SEP requires a positive full hexadecimal address".into())
        );
        assert_eq!(
            console("TRAIL 10"),
            Ok(ConsoleAction::Ctl(CtlCommand::Trail(10)))
        );
        assert_eq!(console("TRAIL 300"), Err("TRAIL must be 0 to 10".into()));
        let mut name = [0u8; 8];
        name[..4].copy_from_slice(b"EAST");
        assert_eq!(
            console("LOOK EAST"),
            Ok(ConsoleAction::Ctl(CtlCommand::Look(name)))
        );
        assert_eq!(
            console("LOOK east"),
            Err("LOOK needs one to eight uppercase letters or digits".into())
        );
        assert_eq!(
            console("CLEAR ALL"),
            Ok(ConsoleAction::Ctl(CtlCommand::Clear(CtlKind::All)))
        );
        assert_eq!(
            console("CLEAR SOMETHING"),
            Err("CLEAR takes RBL, HALO, SEP, LOOK or ALL".into())
        );
    }

    // REQ: OA-DEMO-007
    #[test]
    fn an_unknown_word_or_a_wrong_field_count_is_refused_with_the_console_text() {
        for line in [
            "",
            "FOO",
            "NEXT 1",
            "SELECT",
            "ASSIGNED",
            "UNDO now",
            "ho_offer 1",
        ] {
            assert_eq!(console(line), Err(UNKNOWN_ENTRY.into()), "{line:?}");
        }
        // The console refuses the demo words as unknown, as it always did.
        for line in ["HEADING 270", "SPEED 250", "RESUME"] {
            assert_eq!(console(line), Err(UNKNOWN_ENTRY.into()), "{line:?}");
        }
    }

    // REQ: OA-DEMO-004
    #[test]
    fn heading_takes_one_to_three_hundred_sixty_and_stores_north_as_zero() {
        let h = |n: u16| Ok(DemoAction::Pilot(PilotEntry::Heading(n)));
        assert_eq!(pilot("HEADING 1"), h(1));
        assert_eq!(pilot("HEADING 270"), h(270));
        assert_eq!(pilot("HEADING 359"), h(359));
        assert_eq!(pilot("HEADING 360"), h(0));
        assert_eq!(pilot("HEADING 090"), h(90));
        let refusal = Err("HEADING requires 1 to 360 degrees".to_owned());
        for line in [
            "HEADING",
            "HEADING 0",
            "HEADING 361",
            "HEADING 1000",
            "HEADING -90",
            "HEADING +90",
            "HEADING 27.5",
            "HEADING abc",
            "HEADING 270 DAL530",
            "HEADING 270 R",
        ] {
            assert_eq!(pilot(line), refusal, "{line:?}");
        }
    }

    // REQ: OA-DEMO-004
    #[test]
    fn speed_takes_one_hundred_to_five_hundred_knots() {
        let s = |n: u16| Ok(DemoAction::Pilot(PilotEntry::Speed(n)));
        assert_eq!(pilot("SPEED 100"), s(100));
        assert_eq!(pilot("SPEED 250"), s(250));
        assert_eq!(pilot("SPEED 500"), s(500));
        let refusal = Err("SPEED requires 100 to 500 knots".to_owned());
        for line in [
            "SPEED",
            "SPEED 99",
            "SPEED 501",
            "SPEED 0",
            "SPEED -250",
            "SPEED +250",
            "SPEED 250.5",
            "SPEED fast",
            "SPEED 250 250",
            "SPEED 65536",
        ] {
            assert_eq!(pilot(line), refusal, "{line:?}");
        }
    }

    // REQ: OA-DEMO-004
    #[test]
    fn resume_takes_no_argument() {
        assert_eq!(pilot("RESUME"), Ok(DemoAction::Pilot(PilotEntry::Resume)));
        assert_eq!(
            pilot("  RESUME  "),
            Ok(DemoAction::Pilot(PilotEntry::Resume))
        );
        for line in ["RESUME 270", "RESUME NOW"] {
            assert_eq!(
                pilot(line),
                Err("RESUME takes no argument".to_owned()),
                "{line:?}"
            );
        }
        // Words are case sensitive, like the rest of the grammar.
        assert_eq!(pilot("resume"), Err(UNKNOWN_ENTRY.to_owned()));
        assert_eq!(pilot("heading 270"), Err(UNKNOWN_ENTRY.to_owned()));
    }

    // REQ: OA-DEMO-007
    #[test]
    fn a_demo_line_over_the_limit_or_with_a_control_byte_is_refused() {
        let long = format!("SELECT {}", "A".repeat(MAX_ENTRY_BYTES));
        let text = format!("entry must be at most {MAX_ENTRY_BYTES} printable ASCII bytes");
        assert_eq!(pilot(&long), Err(text.clone()));
        assert_eq!(pilot("HEADING 2\u{1}0"), Err(text.clone()));
        assert_eq!(pilot("HEADING 27\u{e9}"), Err(text));
        // The exact limit is held; a tab separates fields as a space does.
        let edge = format!("SELECT {}", "1".repeat(MAX_ENTRY_BYTES - 7));
        assert_ne!(
            pilot(&edge),
            Err(format!(
                "entry must be at most {MAX_ENTRY_BYTES} printable ASCII bytes"
            ))
        );
        assert_eq!(
            pilot("HEADING\t270"),
            Ok(DemoAction::Pilot(PilotEntry::Heading(270)))
        );
    }

    // REQ: OA-DEMO-007
    #[test]
    fn a_demo_line_that_is_not_a_pilot_word_reads_as_a_console_entry() {
        assert_eq!(
            pilot("ASSIGNED 11000"),
            Ok(DemoAction::Console(ConsoleAction::Intent(
                Intent::SetAssignedAltitude(11000)
            )))
        );
        assert_eq!(pilot("FOO"), Err(UNKNOWN_ENTRY.to_owned()));
    }

    // REQ: OA-DEMO-007
    #[test]
    fn an_address_takes_the_last_full_value_and_no_more() {
        assert_eq!(
            console("CA_SUPPRESS 1FFFFFF"),
            Ok(ConsoleAction::CaSuppress(0x01ff_ffff))
        );
        assert_eq!(
            console("CA_SUPPRESS 2000000"),
            Err("CA_SUPPRESS requires a positive full address".to_owned())
        );
        assert_eq!(
            console("CA_SUPPRESS 0"),
            Err("CA_SUPPRESS requires a positive full address".to_owned())
        );
        assert_eq!(
            console("SELECT 1FFFFFF"),
            Ok(ConsoleAction::Select(0x01ff_ffff))
        );
        assert_eq!(
            console("SELECT 2000000"),
            Err("SELECT requires a positive full address".to_owned())
        );
    }

    // REQ: OA-DEMO-007
    #[test]
    fn clear_takes_each_kind_by_its_own_word() {
        for (word, kind) in [
            ("RBL", CtlKind::Lines),
            ("HALO", CtlKind::Halos),
            ("SEP", CtlKind::Seps),
            ("LOOK", CtlKind::Looks),
            ("ALL", CtlKind::All),
        ] {
            assert_eq!(
                console(&format!("CLEAR {word}")),
                Ok(ConsoleAction::Ctl(CtlCommand::Clear(kind))),
                "{word}"
            );
        }
        assert_eq!(
            console("CLEAR ROUTE"),
            Err("CLEAR takes RBL, HALO, SEP, LOOK or ALL".to_owned())
        );
    }

    // REQ: OA-DEMO-007
    #[test]
    fn a_degree_value_is_digits_with_at_most_seven_fraction_digits_inside_the_limit() {
        assert_eq!(parse_degrees_e7("1.1234567", 90), Some(11_234_567));
        assert_eq!(parse_degrees_e7("-1.5", 90), Some(-15_000_000));
        assert_eq!(parse_degrees_e7("+2", 90), Some(20_000_000));
        assert_eq!(parse_degrees_e7("90", 90), Some(900_000_000));
        assert_eq!(parse_degrees_e7("90.0000001", 90), None);
        assert_eq!(parse_degrees_e7("91", 90), None);
        assert_eq!(parse_degrees_e7("1.12345678", 90), None);
        for bad in ["", "-", ".5", "1a", "1.2a", "a.5", "1.-2", "--1", "1..2"] {
            assert_eq!(parse_degrees_e7(bad, 90), None, "{bad:?}");
        }
    }

    // REQ: OA-DEMO-007
    #[test]
    fn a_unit_name_is_one_to_eight_uppercase_letters_or_digits() {
        assert!(console("LOOK ABCDEFGH").is_ok());
        assert!(console("LOOK A").is_ok());
        let refusal = Err("LOOK needs one to eight uppercase letters or digits".to_owned());
        assert_eq!(console("LOOK ABCDEFGHI"), refusal);
        assert_eq!(console("LOOK abc"), refusal);
        assert_eq!(console("LOOK AB-C"), refusal);
    }

    // REQ: OA-DEMO-007
    #[test]
    fn a_halo_radius_is_one_tenth_to_one_hundred_nautical_miles() {
        let refusal = Err("HALO radius must be 0.1 to 100 NM".to_owned());
        assert_eq!(
            console("HALO A43B91 100.0"),
            Ok(ConsoleAction::Ctl(CtlCommand::Halo(0xA4_3B91, 1000)))
        );
        assert_eq!(console("HALO A43B91 100.1"), refusal);
        assert_eq!(console("HALO A43B91 0.0"), refusal);
        assert_eq!(console("HALO A43B91 1.a"), refusal);
        assert_eq!(console("HALO A43B91 2.55"), refusal);
    }

    // REQ: OA-DEMO-004
    #[test]
    fn a_digit_run_is_plain_digits_within_its_length() {
        assert_eq!(digits("007", 3), Some(7));
        assert_eq!(digits("0001", 3), None);
        assert_eq!(digits("", 3), None);
        assert_eq!(digits("1a", 3), None);
        assert_eq!(digits("+1", 3), None);
        assert_eq!(digits("99999", 5), None);
    }

    // REQ: OA-DEMO-007
    #[test]
    fn an_empty_unit_name_is_refused() {
        assert!(parse_unit_name("").is_err());
        assert!(parse_unit_name("A").is_ok());
    }

    // REQ: OA-DEMO-004
    #[test]
    fn a_pilot_line_of_exactly_one_hundred_twenty_eight_bytes_is_read_and_one_more_is_refused() {
        let at = |len: usize| format!("HEADING{}270", " ".repeat(len - 10));
        assert_eq!(at(128).len(), 128);
        assert_eq!(
            pilot(&at(128)),
            Ok(DemoAction::Pilot(PilotEntry::Heading(270)))
        );
        assert_eq!(
            pilot(&at(129)),
            Err("entry must be at most 128 printable ASCII bytes".to_owned())
        );
    }
}
