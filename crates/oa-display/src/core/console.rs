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
    parse_console_within(fields, Numbers::LOCAL)
}

/// How many positions and sectors a session has: the numbers an entry may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Numbers {
    pub positions: u32,
    pub sectors: u32,
}

impl Numbers {
    /// The two fixed positions of a session with no sector config, each its own sector.
    pub const LOCAL: Self = Self {
        positions: 2,
        sectors: 2,
    };
}

/// [`parse_console`] in a session of `numbers` positions and sectors.
pub fn parse_console_within(fields: &[&str], numbers: Numbers) -> Result<ConsoleAction, String> {
    let parse_unit = |text: &str| check_unit_within(text.parse().unwrap_or(0), numbers.sectors);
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
            check_actor(unit.parse().unwrap_or(0), numbers.positions).map(ConsoleAction::Actor)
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
            (None, _) if !name.bytes().all(|b| b.is_ascii_digit()) => {
                return Err(HANDOFF_UNIT_REFUSAL.into())
            }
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

/// One word of the entry grammar: what it takes, what it does and how it is refused. The handbook's
/// console table is written from these rows (`tools/gen_handbook_ref.py`); the tests of this file
/// hold each row to what [`parse_demo`] reads and refuses, and the words of the rows to the words
/// the grammar names, so the table cannot differ from the code. Rows are kept in the shape that
/// script reads: one literal for each const, strings on one line.
// A7.2: cold struct (a const table of documentation), size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WordDoc {
    pub word: &'static str,
    /// The arguments after the word, by name; empty if none.
    pub args: &'static str,
    /// A line the grammar reads.
    pub example: &'static str,
    pub does: &'static str,
    /// `console and demo`, or `demo only`.
    pub taken_by: &'static str,
    /// Every refusal text the word can give, in the grammar's words.
    pub refusals: &'static [&'static str],
    /// The requirements that state the word.
    pub req: &'static str,
}

pub const WORD_NEXT: WordDoc = WordDoc {
    word: "NEXT",
    args: "",
    example: "NEXT",
    does: "Step the session on.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-DEMO-007",
};
pub const WORD_QUIT: WordDoc = WordDoc {
    word: "QUIT",
    args: "",
    example: "QUIT",
    does: "End the session.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-DEMO-007",
};
pub const WORD_UNDO: WordDoc = WordDoc {
    word: "UNDO",
    args: "",
    example: "UNDO",
    does: "Reverse the last accepted flight entry. A marked emergency is not taken back by it: EMERGENCY_END ends one.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-UI-023",
};
pub const WORD_ENTER: WordDoc = WordDoc {
    word: "ENTER",
    args: "",
    example: "ENTER",
    does: "Confirm a pending take.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-UI-022",
};
pub const WORD_SELECT: WordDoc = WordDoc {
    word: "SELECT",
    args: "address",
    example: "SELECT A43B91",
    does: "Select the flight with this hexadecimal address.",
    taken_by: "console and demo",
    refusals: &[
        "invalid hexadecimal address; check the id",
        "SELECT requires a positive full address",
    ],
    req: "OA-DEMO-007",
};
pub const WORD_CA_SUPPRESS: WordDoc = WordDoc {
    word: "CA_SUPPRESS",
    args: "address",
    example: "CA_SUPPRESS A5DCDE",
    does: "Suppress conflict alert between the selected flight and this other one, for that pair only.",
    taken_by: "console and demo",
    refusals: &["invalid hexadecimal address; check the id", "CA_SUPPRESS requires a positive full address"],
    req: "OA-CA-061",
};
pub const WORD_CA_RESTORE: WordDoc = WordDoc {
    word: "CA_RESTORE",
    args: "number",
    example: "CA_RESTORE 7",
    does: "End the pair suppression with this number now.",
    taken_by: "console and demo",
    refusals: &["CA_RESTORE requires a suppression number"],
    req: "OA-CA-061",
};
pub const WORD_ACTOR: WordDoc = WordDoc {
    word: "ACTOR",
    args: "unit",
    example: "ACTOR 1",
    does: "Set the position the entries are made from, 1 or 2.",
    taken_by: "console and demo",
    refusals: &["ACTOR must be 1 or 2"],
    req: "OA-DEMO-007",
};
pub const WORD_RBL: WordDoc = WordDoc {
    word: "RBL",
    args: "a b",
    example: "RBL A43B91 40.5,-88.25",
    does: "Draw a range and bearing line between two aircraft addresses or lat,lon points.",
    taken_by: "console and demo",
    refusals: &[
        "RBL requires a positive full hexadecimal address",
        "RBL point must be lat,lon in decimal degrees",
    ],
    req: "OA-DSP-117",
};
pub const WORD_HALO: WordDoc = WordDoc {
    word: "HALO",
    args: "address nm",
    example: "HALO A43B91 5.5",
    does: "Draw a halo of this radius, 0.1 to 100 NM, around the aircraft.",
    taken_by: "console and demo",
    refusals: &[
        "HALO requires a positive full hexadecimal address",
        "HALO radius must be 0.1 to 100 NM",
    ],
    req: "OA-DSP-117",
};
pub const WORD_SEP: WordDoc = WordDoc {
    word: "SEP",
    args: "a b",
    example: "SEP A43B91 A5DCDE",
    does: "Show the separation between two aircraft.",
    taken_by: "console and demo",
    refusals: &["SEP requires a positive full hexadecimal address"],
    req: "OA-DSP-117",
};
pub const WORD_TRAIL: WordDoc = WordDoc {
    word: "TRAIL",
    args: "n",
    example: "TRAIL 5",
    does: "Set the length of the history trail.",
    taken_by: "console and demo",
    refusals: &["TRAIL must be 0 to 10"],
    req: "OA-DSP-117",
};
pub const WORD_LOOK: WordDoc = WordDoc {
    word: "LOOK",
    args: "name",
    example: "LOOK ZAU12",
    does: "Quick look at the named unit or sector, one to eight uppercase letters or digits.",
    taken_by: "console and demo",
    refusals: &["LOOK needs one to eight uppercase letters or digits"],
    req: "OA-DSP-117",
};
pub const WORD_CLEAR: WordDoc = WordDoc {
    word: "CLEAR",
    args: "kind",
    example: "CLEAR ALL",
    does: "Clear the controller tools of one kind: RBL, HALO, SEP, LOOK or ALL.",
    taken_by: "console and demo",
    refusals: &["CLEAR takes RBL, HALO, SEP, LOOK or ALL"],
    req: "OA-DSP-117",
};
pub const WORD_ASSIGNED: WordDoc = WordDoc {
    word: "ASSIGNED",
    args: "feet",
    example: "ASSIGNED 31000",
    does: "Set the assigned altitude of the selected flight.",
    taken_by: "console and demo",
    refusals: &["ASSIGNED requires integer feet"],
    req: "OA-DEMO-007",
};
pub const WORD_UNASSIGNED: WordDoc = WordDoc {
    word: "UNASSIGNED",
    args: "",
    example: "UNASSIGNED",
    does: "Clear the assigned altitude of the selected flight.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-DEMO-007",
};
pub const WORD_INTERIM: WordDoc = WordDoc {
    word: "INTERIM",
    args: "feet",
    example: "INTERIM 24000",
    does: "Set the interim altitude of the selected flight.",
    taken_by: "console and demo",
    refusals: &["INTERIM requires integer feet"],
    req: "OA-DEMO-007",
};
pub const WORD_CLEAR_INTERIM: WordDoc = WordDoc {
    word: "CLEAR_INTERIM",
    args: "",
    example: "CLEAR_INTERIM",
    does: "Clear the interim altitude of the selected flight.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-DEMO-007",
};
pub const WORD_HO_OFFER: WordDoc = WordDoc {
    word: "HO_OFFER",
    args: "unit",
    example: "HO_OFFER 2",
    does: "Offer the selected flight to the unit. The demo also takes WEST, EAST, NORTH or SOUTH.",
    taken_by: "console and demo",
    refusals: &[
        "handoff unit must be 1 or 2",
        "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH",
    ],
    req: "OA-DEMO-007",
};
pub const WORD_HO_ACCEPT: WordDoc = WordDoc {
    word: "HO_ACCEPT",
    args: "unit",
    example: "HO_ACCEPT 2",
    does: "Accept the flight the unit has offered. The demo also takes WEST, EAST, NORTH or SOUTH.",
    taken_by: "console and demo",
    refusals: &[
        "handoff unit must be 1 or 2",
        "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH",
    ],
    req: "OA-DEMO-007",
};
pub const WORD_HO_TAKE: WordDoc = WordDoc {
    word: "HO_TAKE",
    args: "unit",
    example: "HO_TAKE 2",
    does: "Take the flight from the unit; the take waits for ENTER.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-UI-022",
};
pub const WORD_HO_CANCEL: WordDoc = WordDoc {
    word: "HO_CANCEL",
    args: "unit",
    example: "HO_CANCEL 2",
    does: "Cancel the handoff to the unit.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-DEMO-007",
};
pub const WORD_PO_REQUEST: WordDoc = WordDoc {
    word: "PO_REQUEST",
    args: "unit",
    example: "PO_REQUEST 2",
    does: "Ask the unit for a point-out of the selected flight.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-UI-028",
};
pub const WORD_PO_APPROVE: WordDoc = WordDoc {
    word: "PO_APPROVE",
    args: "unit",
    example: "PO_APPROVE 2",
    does: "Approve the unit's point-out request.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-UI-028",
};
pub const WORD_PO_REFUSE: WordDoc = WordDoc {
    word: "PO_REFUSE",
    args: "unit",
    example: "PO_REFUSE 2",
    does: "Refuse the unit's point-out request.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-UI-028",
};
pub const WORD_PO_CANCEL: WordDoc = WordDoc {
    word: "PO_CANCEL",
    args: "unit",
    example: "PO_CANCEL 2",
    does: "Cancel the point-out asked of the unit.",
    taken_by: "console and demo",
    refusals: &["handoff unit must be 1 or 2"],
    req: "OA-UI-028",
};
pub const WORD_HEADING: WordDoc = WordDoc {
    word: "HEADING",
    args: "degrees",
    example: "HEADING 270",
    does: "Tell the simulated pilot to fly this heading, 1 to 360 degrees.",
    taken_by: "demo only",
    refusals: &["HEADING requires 1 to 360 degrees"],
    req: "OA-DEMO-004",
};
pub const WORD_SPEED: WordDoc = WordDoc {
    word: "SPEED",
    args: "knots",
    example: "SPEED 250",
    does: "Tell the simulated pilot to fly this speed, 100 to 500 knots.",
    taken_by: "demo only",
    refusals: &["SPEED requires 100 to 500 knots"],
    req: "OA-DEMO-004",
};
pub const WORD_RESUME: WordDoc = WordDoc {
    word: "RESUME",
    args: "",
    example: "RESUME",
    does: "Tell the simulated pilot to fly the present heading.",
    taken_by: "demo only",
    refusals: &["RESUME takes no argument"],
    req: "OA-DEMO-004",
};
pub const WORD_ANY_OTHER: WordDoc = WordDoc {
    word: "(any other line)",
    args: "",
    example: "",
    does: "A word not in this table, a known word with the wrong number of arguments, or an empty line.",
    taken_by: "console and demo",
    refusals: &["unknown or malformed console action"],
    req: "OA-DEMO-007",
};
pub const WORD_LONG_LINE: WordDoc = WordDoc {
    word: "(a longer line)",
    args: "",
    example: "",
    does:
        "A demo line of more than 128 bytes, or one with a character that is not printable ASCII.",
    taken_by: "demo only",
    refusals: &["entry must be at most 128 printable ASCII bytes"],
    req: "OA-DEMO-007",
};

/// Every row of the console table, in the order the grammar reads the words.
pub const CONSOLE_WORDS: [WordDoc; 31] = [
    WORD_NEXT,
    WORD_QUIT,
    WORD_UNDO,
    WORD_ENTER,
    WORD_SELECT,
    WORD_CA_SUPPRESS,
    WORD_CA_RESTORE,
    WORD_ACTOR,
    WORD_RBL,
    WORD_HALO,
    WORD_SEP,
    WORD_TRAIL,
    WORD_LOOK,
    WORD_CLEAR,
    WORD_ASSIGNED,
    WORD_UNASSIGNED,
    WORD_INTERIM,
    WORD_CLEAR_INTERIM,
    WORD_HO_OFFER,
    WORD_HO_ACCEPT,
    WORD_HO_TAKE,
    WORD_HO_CANCEL,
    WORD_PO_REQUEST,
    WORD_PO_APPROVE,
    WORD_PO_REFUSE,
    WORD_PO_CANCEL,
    WORD_HEADING,
    WORD_SPEED,
    WORD_RESUME,
    WORD_ANY_OTHER,
    WORD_LONG_LINE,
];

/// The refusal of a demo handoff entry whose unit is neither a number nor a neighbour. The engine
/// writes it after `REFUSED: `.
pub const HANDOFF_UNIT_REFUSAL: &str = "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH";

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
    check_address(u32::from_str_radix(text, 16).unwrap_or(0), verb)
}

/// The rule for an aircraft address, whether read from typed text or carried in a request: positive
/// and within 24 bits and the non-ICAO flag.
pub fn check_address(address: u32, verb: &str) -> Result<u32, String> {
    if address != 0 && address <= 0x01ff_ffff {
        Ok(address)
    } else {
        Err(format!(
            "{verb} requires a positive full hexadecimal address"
        ))
    }
}

/// The largest latitude and longitude of a fixed point, in whole degrees.
pub const POINT_LAT_LIMIT_DEG: i32 = 90;
pub const POINT_LON_LIMIT_DEG: i32 = 180;

/// The rule for a fixed point in 1e-7 degrees, whether read from typed text or carried in a request.
pub fn point_in_range(lat_e7: i32, lon_e7: i32) -> bool {
    lat_e7.unsigned_abs() <= POINT_LAT_LIMIT_DEG.unsigned_abs() * 10_000_000
        && lon_e7.unsigned_abs() <= POINT_LON_LIMIT_DEG.unsigned_abs() * 10_000_000
}

/// The refusal for a fixed point that is not decimal degrees within range.
pub const RBL_POINT_TEXT: &str = "RBL point must be lat,lon in decimal degrees";

/// A target address, or a fixed point as `lat,lon` in decimal degrees.
fn parse_anchor(text: &str) -> Result<Anchor, String> {
    let Some((lat, lon)) = text.split_once(',') else {
        return Ok(Anchor::Target(parse_address(text, "RBL")?));
    };
    let bad = || RBL_POINT_TEXT.to_owned();
    // Read to the widest an i32 of 1e-7 degrees holds; the range of a point is `point_in_range`.
    let (lat_e7, lon_e7) = (
        parse_degrees_e7(lat, 214).ok_or_else(bad)?,
        parse_degrees_e7(lon, 214).ok_or_else(bad)?,
    );
    if !point_in_range(lat_e7, lon_e7) {
        return Err(bad());
    }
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

/// The rule for a handoff unit, whether read from typed text or carried in a request.
pub fn check_unit(unit: u32) -> Result<u32, String> {
    check_unit_within(unit, Numbers::LOCAL.sectors)
}

/// [`check_unit`] in a session of `sectors` sectors.
pub fn check_unit_within(unit: u32, sectors: u32) -> Result<u32, String> {
    if (1..=sectors).contains(&unit) {
        Ok(unit)
    } else if sectors == 2 {
        Err("handoff unit must be 1 or 2".into())
    } else {
        Err(format!("handoff unit must be 1 to {sectors}"))
    }
}

/// The rule for the position `ACTOR` names, in a session of `positions` positions.
pub fn check_actor(unit: u32, positions: u32) -> Result<u32, String> {
    if (1..=positions).contains(&unit) {
        Ok(unit)
    } else if positions == 2 {
        Err("ACTOR must be 1 or 2".into())
    } else {
        Err(format!("ACTOR must be 1 to {positions}"))
    }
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

    // An address typed and one carried in a request keep the same limits.
    // Break: take zero, or 26 bits.
    // REQ: OA-DEMO-007
    #[test]
    fn the_address_rule_refuses_zero_and_more_than_the_flag_and_24_bits() {
        let refused = Err("SEP requires a positive full hexadecimal address".to_owned());
        for (address, text, want) in [
            (1, "1", Ok(1)),
            (0x01ff_ffff, "0x1FFFFFF", Ok(0x01ff_ffff)),
            (0x0200_0000, "2000000", refused.clone()),
            (0, "0", refused),
        ] {
            assert_eq!(check_address(address, "SEP"), want);
            assert_eq!(parse_address(text, "SEP"), want);
        }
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

    /// A line of each refusal, with the text it is refused with.
    const REFUSAL_CASES: [(&str, &str); 37] = [
        ("NEXT 1", "unknown or malformed console action"),
        ("QUIT 1", "unknown or malformed console action"),
        ("UNDO 1", "unknown or malformed console action"),
        ("ENTER 1", "unknown or malformed console action"),
        ("SELECT zz", "invalid hexadecimal address; check the id"),
        ("SELECT 0", "SELECT requires a positive full address"),
        (
            "CA_SUPPRESS zz",
            "invalid hexadecimal address; check the id",
        ),
        (
            "CA_SUPPRESS 0",
            "CA_SUPPRESS requires a positive full address",
        ),
        ("CA_RESTORE x", "CA_RESTORE requires a suppression number"),
        ("ACTOR 3", "ACTOR must be 1 or 2"),
        (
            "RBL zz A43B91",
            "RBL requires a positive full hexadecimal address",
        ),
        (
            "RBL 95,0 A43B91",
            "RBL point must be lat,lon in decimal degrees",
        ),
        (
            "HALO 0 5",
            "HALO requires a positive full hexadecimal address",
        ),
        ("HALO A43B91 100.1", "HALO radius must be 0.1 to 100 NM"),
        (
            "SEP 0 A43B91",
            "SEP requires a positive full hexadecimal address",
        ),
        ("TRAIL x", "TRAIL must be 0 to 10"),
        (
            "LOOK zau",
            "LOOK needs one to eight uppercase letters or digits",
        ),
        ("CLEAR NONE", "CLEAR takes RBL, HALO, SEP, LOOK or ALL"),
        ("ASSIGNED x", "ASSIGNED requires integer feet"),
        ("UNASSIGNED 1", "unknown or malformed console action"),
        ("INTERIM x", "INTERIM requires integer feet"),
        ("CLEAR_INTERIM 1", "unknown or malformed console action"),
        ("HO_OFFER 3", "handoff unit must be 1 or 2"),
        (
            "HO_OFFER up",
            "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH",
        ),
        ("HO_ACCEPT 0", "handoff unit must be 1 or 2"),
        (
            "HO_ACCEPT up",
            "HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH",
        ),
        ("HO_TAKE 3", "handoff unit must be 1 or 2"),
        ("HO_CANCEL 3", "handoff unit must be 1 or 2"),
        ("PO_REQUEST 3", "handoff unit must be 1 or 2"),
        ("PO_APPROVE 3", "handoff unit must be 1 or 2"),
        ("PO_REFUSE 3", "handoff unit must be 1 or 2"),
        ("PO_CANCEL 3", "handoff unit must be 1 or 2"),
        ("HEADING 361", "HEADING requires 1 to 360 degrees"),
        ("SPEED 99", "SPEED requires 100 to 500 knots"),
        ("RESUME 1", "RESUME takes no argument"),
        ("FLY", "unknown or malformed console action"),
        (
            "NEXT\u{1}",
            "entry must be at most 128 printable ASCII bytes",
        ),
    ];

    // Derivation: the handbook's console table is written from CONSOLE_WORDS, so each row must be
    // what the grammar does. A row's example is read by `parse_demo` as its own word; each refusal
    // line gives exactly the text of a row of its word (the first word of the line names the row,
    // the two catch-all rows take the rest); every refusal text of a row is given by some line; and
    // the words the grammar names, found in the source of the two readers, are the words of the rows.
    // REQ: OA-DEMO-007
    #[test]
    fn the_console_word_table_is_what_the_grammar_reads_and_refuses() {
        let row = |word: &str| CONSOLE_WORDS.iter().find(|r| r.word == word);
        for r in &CONSOLE_WORDS {
            if r.example.is_empty() {
                continue;
            }
            assert!(
                parse_demo(r.example).is_ok(),
                "{} reads {:?}",
                r.word,
                r.example
            );
            assert_eq!(r.example.split(' ').next(), Some(r.word), "{}", r.word);
            assert!(r.req.starts_with("OA-"), "{}", r.word);
        }
        let mut given = std::collections::BTreeSet::new();
        for (line, text) in REFUSAL_CASES {
            assert_eq!(parse_demo(line), Err(text.to_owned()), "{line:?}");
            let first = line.split(' ').next().unwrap_or("");
            let owner = row(first).or_else(|| {
                if text.starts_with("entry must be") {
                    row("(a longer line)")
                } else {
                    row("(any other line)")
                }
            });
            let owner = owner.expect("a row for the line");
            assert!(
                owner.refusals.contains(&text),
                "{line:?} is refused as {text:?}, which {} lacks",
                owner.word
            );
            given.insert((owner.word, text));
        }
        for r in &CONSOLE_WORDS {
            for text in r.refusals {
                assert!(
                    given.contains(&(r.word, *text)),
                    "no line gives {:?} for {}",
                    text,
                    r.word
                );
            }
        }
        // The two fixed texts are the constants the readers use.
        assert_eq!(WORD_ANY_OTHER.refusals, [UNKNOWN_ENTRY]);
        assert_eq!(
            WORD_LONG_LINE.refusals,
            [format!(
                "entry must be at most {MAX_ENTRY_BYTES} printable ASCII bytes"
            )]
        );
        assert!(WORD_HO_OFFER.refusals.contains(&HANDOFF_UNIT_REFUSAL));
        assert_eq!(
            WORD_HALO.refusals.get(1).copied(),
            Some(&*format!(
                "HALO radius must be 0.1 to {} NM",
                MAX_HALO_TENTHS / 10
            ))
        );
    }

    // REQ: OA-FLT-094
    #[test]
    fn a_session_of_more_positions_and_sectors_takes_their_numbers_and_no_more() {
        let three = Numbers {
            positions: 3,
            sectors: 4,
        };
        let within = |line: &str| {
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            parse_console_within(&fields, three)
        };
        assert_eq!(within("ACTOR 3"), Ok(ConsoleAction::Actor(3)));
        assert!(within("ACTOR 4").is_err_and(|why| why.ends_with("1 to 3")));
        assert!(within("HO_OFFER 4").is_ok());
        assert!(within("PO_REQUEST 5").is_err_and(|why| why.ends_with("1 to 4")));
    }

    // Derivation: the words the two readers name are found in their source, between the head of
    // `parse_console` and the table, as `["WORD"` slice patterns and the `word @ ("A" | "B")` of
    // the neighbour handoffs; they are the words of the table and no others.
    // REQ: OA-DEMO-007
    #[test]
    fn the_words_the_grammar_names_are_the_words_of_the_table() {
        let src = include_str!("console.rs");
        let from = src.find("pub fn parse_console").expect("reader");
        let to = src
            .find("/// One word of the entry grammar")
            .expect("table");
        let mut found = std::collections::BTreeSet::new();
        for piece in src[from..to].split("[\"").skip(1) {
            if let Some((word, rest)) = piece.split_once('"') {
                let bare =
                    !word.is_empty() && word.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
                if bare && (rest.starts_with(',') || rest.starts_with(']')) {
                    found.insert(word.to_owned());
                }
            }
        }
        for word in ["HO_OFFER", "HO_ACCEPT"] {
            assert!(src[from..to].contains(&format!("\"{word}\"")));
            found.insert(word.to_owned());
        }
        let table: std::collections::BTreeSet<String> = CONSOLE_WORDS
            .iter()
            .filter(|r| !r.word.starts_with('('))
            .map(|r| r.word.to_owned())
            .collect();
        assert_eq!(found, table);
        assert_eq!(table.len(), CONSOLE_WORDS.len() - 2);
    }

    // REQ: OA-DEMO-007
    #[test]
    fn every_handoff_and_point_out_word_refuses_a_unit_that_is_not_1_or_2() {
        for word in [
            "HO_OFFER",
            "HO_ACCEPT",
            "HO_TAKE",
            "HO_CANCEL",
            "PO_REQUEST",
            "PO_APPROVE",
            "PO_REFUSE",
            "PO_CANCEL",
        ] {
            for bad in ["0", "3", "x", "-1"] {
                assert_eq!(
                    console(&format!("{word} {bad}")),
                    Err("handoff unit must be 1 or 2".into()),
                    "{word} {bad}"
                );
            }
            assert!(console(&format!("{word} 1")).is_ok(), "{word} 1");
        }
    }
}
