//! The console grammar of the marked emergencies (OA-CA-095): `EMERGENCY` marks the selected
//! aircraft, `EMERGENCY <key>` the track of a key, `EMERGENCY_LIST` shows every mark, and the
//! other words name a mark by its number.
//! The position that states them is the actor's; no principal, role or reason is typed to mark,
//! since a mark is one action (JO 7110.65BB 10-2-1 asks for the rest afterwards).

use crate::ca_console::check_reason;
use crate::emergency_marks::MAX_EMERGENCIES;
use crate::emergency_marks::{
    Detail, DetailField, DetailText, TypeName, BAD_FUEL, BAD_PERSONS, BAD_TEXT, BAD_TYPE,
};
use oa_display::core::console::WordDoc;
use oa_safety::inhibit::REASON_BYTES;

/// One entry on the marked emergencies.
// A7.2: cold, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmergencyEntry {
    /// Mark the selected aircraft, or the track of `key`.
    Mark { key: Option<u32> },
    /// End the emergency `id`, for a reason; for one that is not on the selected aircraft the
    /// first word of it is the aircraft's callsign or key.
    End {
        id: u32,
        reason: [u8; REASON_BYTES],
        reason_len: u8,
    },
    /// State one detail of the emergency `id`.
    State { id: u32, detail: Detail },
    /// Set one detail of the emergency `id` back to not obtained.
    Clear { id: u32, field: DetailField },
    /// Move the emergency `id` to the selected aircraft.
    Move { id: u32 },
    /// What the lines of the emergencies `ids` say has been read and checked; zeros past the
    /// last.
    Checked { ids: [u32; MAX_EMERGENCIES] },
    /// The emergency `id` has been passed to the other facility by voice: the flight `callsign`,
    /// all zero where the mark has one to pass.
    Passed { id: u32, callsign: [u8; 8] },
    /// Mark the flight called `callsign`, which need not be on any track.
    Flight { callsign: [u8; 8], plan: [u8; 12] },
    /// Show a page of every mark held, from 1.
    List { page: u32 },
}

impl EmergencyEntry {
    /// The command word, for the console row.
    pub fn verb(&self) -> &'static str {
        match self {
            Self::Mark { .. } => "EMERGENCY",
            Self::End { .. } => "EMERGENCY_END",
            Self::State { detail, .. } => match detail {
                Detail::Nature(_) => "EMERGENCY_NATURE",
                Detail::Wishes(_) => "EMERGENCY_WISHES",
                Detail::FuelMinutes(_) => "EMERGENCY_FUEL",
                Detail::Persons(_) => "EMERGENCY_PERSONS",
                Detail::Type(_) => "EMERGENCY_TYPE",
            },
            Self::Clear { .. } => "EMERGENCY_CLEAR",
            Self::Move { .. } => "EMERGENCY_MOVE",
            Self::Checked { .. } => "EMERGENCY_CHECKED",
            Self::Passed { .. } => "EMERGENCY_PASSED",
            Self::Flight { .. } => "EMERGENCY_FLIGHT",
            Self::List { .. } => "EMERGENCY_LIST",
        }
    }
}

/// The reason of an end: 1 to 32 characters.
pub(crate) fn end_entry(id: u32, reason: &[u8]) -> Result<EmergencyEntry, String> {
    let (reason, reason_len) = check_reason(reason, "EMERGENCY_END")?;
    Ok(EmergencyEntry::End {
        id,
        reason,
        reason_len,
    })
}

/// A text detail held to the character set, or its refusal.
pub(crate) fn detail_text(text: &[u8]) -> Result<DetailText, String> {
    DetailText::new(text).ok_or_else(|| BAD_TEXT.to_owned())
}

const FLIGHT_USAGE: &str =
    "EMERGENCY_FLIGHT takes the callsign of one flight, and its plan number where two have it";

/// The mark of the pilot who gave the name `callsign`, 2 to 8 letters and digits, with the plan
/// number that tells two flights of that name apart where one is given.
pub(crate) fn flight_entry(callsign: &[u8], plan: &[u8]) -> Result<EmergencyEntry, String> {
    let mut name = [0; 8];
    let mut number = [0; 12];
    match number.get_mut(..plan.len()) {
        Some(to) if plan.iter().all(u8::is_ascii_graphic) => to.copy_from_slice(plan),
        _ => return Err(FLIGHT_USAGE.to_owned()),
    }
    match name.get_mut(..callsign.len()) {
        Some(to) if callsign.len() > 1 && callsign.iter().all(u8::is_ascii_alphanumeric) => {
            to.copy_from_slice(callsign);
            name.make_ascii_uppercase();
            Ok(EmergencyEntry::Flight {
                callsign: name,
                plan: number,
            })
        }
        _ => Err(FLIGHT_USAGE.to_owned()),
    }
}

const CHECKED_USAGE: &str = "EMERGENCY_CHECKED takes the numbers of the emergencies read";
const PASSED_USAGE: &str =
    "EMERGENCY_PASSED takes the number of the emergency, and the callsign where two flights of it are due";

/// The emergencies `ids` read as checked: at least one, none 0.
pub(crate) fn checked_entry(ids: &[u32]) -> Result<EmergencyEntry, String> {
    let mut kept = [0; MAX_EMERGENCIES];
    match kept.get_mut(..ids.len()) {
        Some(to) if !ids.is_empty() && !ids.contains(&0) => to.copy_from_slice(ids),
        _ => return Err(CHECKED_USAGE.to_owned()),
    }
    Ok(EmergencyEntry::Checked { ids: kept })
}

/// The flight `callsign` of the emergency `id` passed; empty where it need not be named.
pub(crate) fn passed_entry(id: u32, callsign: &[u8]) -> Result<EmergencyEntry, String> {
    let mut name = [0; 8];
    match name.get_mut(..callsign.len()) {
        Some(to) if callsign.iter().all(u8::is_ascii_alphanumeric) => to.copy_from_slice(callsign),
        _ => return Err(PASSED_USAGE.to_owned()),
    }
    name.make_ascii_uppercase();
    Ok(EmergencyEntry::Passed { id, callsign: name })
}

/// A type designator, or its refusal.
pub(crate) fn type_name(text: &[u8]) -> Result<TypeName, String> {
    TypeName::new(text).ok_or_else(|| BAD_TYPE.to_owned())
}

const USAGE: &str =
    "EMERGENCY entries take a number, then a reason, text or number; see the grammar";

/// The emergency entry in `fields`, or `None` when the first field is not one of its words.
pub fn parse_emergency(fields: &[&str]) -> Option<Result<EmergencyEntry, String>> {
    let (verb, rest) = fields.split_first()?;
    if !matches!(
        *verb,
        "EMERGENCY"
            | "EMERGENCY_END"
            | "EMERGENCY_NATURE"
            | "EMERGENCY_WISHES"
            | "EMERGENCY_FUEL"
            | "EMERGENCY_PERSONS"
            | "EMERGENCY_TYPE"
            | "EMERGENCY_CLEAR"
            | "EMERGENCY_MOVE"
            | "EMERGENCY_CHECKED"
            | "EMERGENCY_PASSED"
            | "EMERGENCY_LIST"
            | "EMERGENCY_FLIGHT"
    ) {
        return None;
    }
    Some(parse_fields(verb, rest))
}

fn parse_fields(verb: &str, rest: &[&str]) -> Result<EmergencyEntry, String> {
    if verb == "EMERGENCY" {
        return match rest {
            [] => Ok(EmergencyEntry::Mark { key: None }),
            [key] => u32::from_str_radix(key, 16)
                .ok()
                .filter(|k| *k != 0)
                .map(|k| EmergencyEntry::Mark { key: Some(k) })
                .ok_or_else(|| {
                    "EMERGENCY takes nothing, or the hexadecimal key of a track".to_owned()
                }),
            _ => Err("EMERGENCY takes nothing, or the hexadecimal key of a track".to_owned()),
        };
    }
    if verb == "EMERGENCY_FLIGHT" {
        return match rest {
            [word] => flight_entry(word.as_bytes(), b""),
            [word, plan] => flight_entry(word.as_bytes(), plan.as_bytes()),
            _ => Err(FLIGHT_USAGE.to_owned()),
        };
    }
    if verb == "EMERGENCY_LIST" {
        let page = match rest {
            [] => Some(1),
            [page] => page.parse::<u32>().ok().filter(|p| *p > 0),
            _ => None,
        };
        return page
            .map(|page| EmergencyEntry::List { page })
            .ok_or_else(|| "EMERGENCY_LIST takes nothing, or a page from 1".to_owned());
    }
    let [id, words @ ..] = rest else {
        return Err(USAGE.to_owned());
    };
    let id = id.parse::<u32>().map_err(|_| USAGE.to_owned())?;
    let joined = words.join(" ");
    let number = |refusal: &str| joined.parse::<u32>().map_err(|_| refusal.to_owned());
    let alone = |entry: EmergencyEntry| {
        words
            .is_empty()
            .then_some(entry)
            .ok_or_else(|| USAGE.to_owned())
    };
    let detail = match verb {
        "EMERGENCY_END" => return end_entry(id, joined.as_bytes()),
        "EMERGENCY_MOVE" => return alone(EmergencyEntry::Move { id }),
        "EMERGENCY_CHECKED" => {
            let ids: Result<Vec<u32>, _> = rest.iter().map(|n| n.parse::<u32>()).collect();
            return checked_entry(&ids.map_err(|_| CHECKED_USAGE.to_owned())?);
        }
        "EMERGENCY_PASSED" => {
            return match words {
                [] => passed_entry(id, b""),
                [name] => passed_entry(id, name.as_bytes()),
                _ => Err(PASSED_USAGE.to_owned()),
            }
        }
        "EMERGENCY_CLEAR" => {
            return DetailField::ALL
                .into_iter()
                .find(|field| field.word() == joined)
                .map(|field| EmergencyEntry::Clear { id, field })
                .ok_or_else(|| {
                    "EMERGENCY_CLEAR takes NATURE, DESIRES, FUEL, PERSONS or TYPE".to_owned()
                })
        }
        "EMERGENCY_TYPE" => Detail::Type(type_name(joined.as_bytes())?),
        "EMERGENCY_NATURE" => Detail::Nature(detail_text(joined.as_bytes())?),
        "EMERGENCY_WISHES" => Detail::Wishes(detail_text(joined.as_bytes())?),
        "EMERGENCY_FUEL" => Detail::FuelMinutes(number(BAD_FUEL)?),
        _ => Detail::Persons(number(BAD_PERSONS)?),
    };
    Ok(EmergencyEntry::State { id, detail })
}

/// The rows of the handbook's table of these words (`tools/gen_handbook_ref.py`), in the shape that
/// script reads; a test holds each to what [`parse_emergency`] reads and refuses.
pub const WORD_MARK: WordDoc = WordDoc {
    word: "EMERGENCY",
    args: "[key]",
    example: "EMERGENCY",
    does: "Mark an emergency on the selected aircraft, or on the track with this hexadecimal key. UNDO does not take it back: EMERGENCY_END ends it.",
    taken_by: "session console",
    refusals: &["EMERGENCY takes nothing, or the hexadecimal key of a track"],
    req: "OA-CA-095",
};
pub const WORD_FLIGHT: WordDoc = WordDoc {
    word: "EMERGENCY_FLIGHT",
    args: "callsign [plan]",
    example: "EMERGENCY_FLIGHT UAL101",
    does: "Mark the pilot who gave this callsign, on a track or on none. With a plan number, give a mark of that callsign its flight plan: the answer then says PLAN ADDED, NO NEW MARK.",
    taken_by: "session console",
    refusals: &["EMERGENCY_FLIGHT takes the callsign of one flight, and its plan number where two have it"],
    req: "OA-CA-095",
};
pub const WORD_END: WordDoc = WordDoc {
    word: "EMERGENCY_END",
    args: "number reason",
    example: "EMERGENCY_END 3 LANDED",
    does: "End the emergency with this number. Where another aircraft is selected, its callsign or key comes before the reason.",
    taken_by: "session console",
    refusals: &["EMERGENCY_END requires a reason of 1 to 32 characters"],
    req: "OA-CA-095",
};
pub const WORD_NATURE: WordDoc = WordDoc {
    word: "EMERGENCY_NATURE",
    args: "number text",
    example: "EMERGENCY_NATURE 3 ENGINE FIRE",
    does: "State the nature of the emergency.",
    taken_by: "session console",
    refusals: &["EMERGENCY text takes 1 to 32 of capital letters, digits, space and . , - /; enter it again"],
    req: "OA-CA-098",
};
pub const WORD_WISHES: WordDoc = WordDoc {
    word: "EMERGENCY_WISHES",
    args: "number text",
    example: "EMERGENCY_WISHES 3 RETURN/LAND",
    does: "State what the pilot wants to do.",
    taken_by: "session console",
    refusals: &["EMERGENCY text takes 1 to 32 of capital letters, digits, space and . , - /; enter it again"],
    req: "OA-CA-098",
};
pub const WORD_FUEL: WordDoc = WordDoc {
    word: "EMERGENCY_FUEL",
    args: "number minutes",
    example: "EMERGENCY_FUEL 3 45",
    does: "State the fuel remaining, in minutes.",
    taken_by: "session console",
    refusals: &["EMERGENCY_FUEL takes the minutes of fuel remaining, 0 to 1440"],
    req: "OA-CA-098",
};
pub const WORD_PERSONS: WordDoc = WordDoc {
    word: "EMERGENCY_PERSONS",
    args: "number persons",
    example: "EMERGENCY_PERSONS 3 180",
    does: "State the persons on board.",
    taken_by: "session console",
    refusals: &["EMERGENCY_PERSONS takes the persons on board, 0 to 999"],
    req: "OA-CA-098",
};
pub const WORD_TYPE: WordDoc = WordDoc {
    word: "EMERGENCY_TYPE",
    args: "number type",
    example: "EMERGENCY_TYPE 3 B738",
    does: "State the aircraft type, where the flight has none or a wrong one.",
    taken_by: "session console",
    refusals: &["EMERGENCY_TYPE takes a type designator of 2 to 4 capital letters and digits; enter it again"],
    req: "OA-CA-098",
};
pub const WORD_CLEAR_DETAIL: WordDoc = WordDoc {
    word: "EMERGENCY_CLEAR",
    args: "number detail",
    example: "EMERGENCY_CLEAR 3 FUEL",
    does: "Set one detail back to not obtained: NATURE, DESIRES, FUEL, PERSONS or TYPE.",
    taken_by: "session console",
    refusals: &["EMERGENCY_CLEAR takes NATURE, DESIRES, FUEL, PERSONS or TYPE"],
    req: "OA-CA-098",
};
pub const WORD_MOVE: WordDoc = WordDoc {
    word: "EMERGENCY_MOVE",
    args: "number",
    example: "EMERGENCY_MOVE 3",
    does: "Move the emergency with its details to the selected aircraft.",
    taken_by: "session console",
    refusals: &["EMERGENCY entries take a number, then a reason, text or number; see the grammar"],
    req: "OA-CA-097",
};
pub const WORD_CHECKED: WordDoc = WordDoc {
    word: "EMERGENCY_CHECKED",
    args: "number [number ...]",
    example: "EMERGENCY_CHECKED 3 4",
    does: "Say that the changes told of these emergencies are read and the aircraft checked, up to 32 of them.",
    taken_by: "session console",
    refusals: &["EMERGENCY_CHECKED takes the numbers of the emergencies read"],
    req: "OA-CA-097",
};
pub const WORD_PASSED: WordDoc = WordDoc {
    word: "EMERGENCY_PASSED",
    args: "number [callsign]",
    example: "EMERGENCY_PASSED 3",
    does: "Say that the emergency is passed by voice to the facility the flight is handed to, with the callsign where two of its flights are due.",
    taken_by: "session console",
    refusals: &["EMERGENCY_PASSED takes the number of the emergency, and the callsign where two flights of it are due"],
    req: "OA-CA-099",
};
pub const WORD_LIST: WordDoc = WordDoc {
    word: "EMERGENCY_LIST",
    args: "[page]",
    example: "EMERGENCY_LIST",
    does: "Show every emergency held, a page at a time.",
    taken_by: "session console",
    refusals: &["EMERGENCY_LIST takes nothing, or a page from 1"],
    req: "OA-CA-098",
};

/// Every row, in the order a controller comes to need them.
pub const EMERGENCY_WORDS: [WordDoc; 13] = [
    WORD_MARK,
    WORD_FLIGHT,
    WORD_END,
    WORD_NATURE,
    WORD_WISHES,
    WORD_FUEL,
    WORD_PERSONS,
    WORD_TYPE,
    WORD_CLEAR_DETAIL,
    WORD_MOVE,
    WORD_CHECKED,
    WORD_PASSED,
    WORD_LIST,
];

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn parse(line: &str) -> Result<EmergencyEntry, String> {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        parse_emergency(&fields).expect("an emergency word")
    }

    // Derivation: the mark takes nothing or a key; the other words take the mark's number and one
    // value, the text held to the character set and length.
    // REQ: OA-CA-095, OA-CA-098
    #[test]
    fn the_entries_read_a_mark_with_nothing_else_and_each_detail_with_its_number() {
        assert_eq!(parse("EMERGENCY"), Ok(EmergencyEntry::Mark { key: None }));
        assert_eq!(
            parse("EMERGENCY ABC123"),
            Ok(EmergencyEntry::Mark {
                key: Some(0xABC123)
            })
        );
        for bad in ["EMERGENCY 0", "EMERGENCY XYZ", "EMERGENCY ABC123 NOW"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse("EMERGENCY_NATURE 2 ENGINE FIRE, NO. 1"),
            Ok(EmergencyEntry::State {
                id: 2,
                detail: Detail::Nature(DetailText::new(b"ENGINE FIRE, NO. 1").unwrap())
            })
        );
        assert_eq!(
            parse("EMERGENCY_WISHES 2 RETURN/LAND").unwrap().verb(),
            "EMERGENCY_WISHES"
        );
        assert_eq!(
            parse("EMERGENCY_FUEL 2 45"),
            Ok(EmergencyEntry::State {
                id: 2,
                detail: Detail::FuelMinutes(45)
            })
        );
        assert_eq!(
            parse("EMERGENCY_PERSONS 2 180"),
            Ok(EmergencyEntry::State {
                id: 2,
                detail: Detail::Persons(180)
            })
        );
        assert!(matches!(
            parse("EMERGENCY_END 2 LANDED"),
            Ok(EmergencyEntry::End { id: 2, .. })
        ));
        assert!(parse("EMERGENCY_END 2").is_err(), "an end needs a reason");
        assert_eq!(parse("EMERGENCY_NATURE 2 fire"), Err(BAD_TEXT.to_owned()));
        assert_eq!(parse("EMERGENCY_NATURE 2 FIRE!"), Err(BAD_TEXT.to_owned()));
        let long = "A".repeat(33);
        assert_eq!(
            parse(&format!("EMERGENCY_NATURE 2 {long}")),
            Err(BAD_TEXT.to_owned())
        );
        assert!(parse(&format!("EMERGENCY_NATURE 2 {}", "A".repeat(32))).is_ok());
        assert_eq!(parse("EMERGENCY_FUEL 2 LOTS"), Err(BAD_FUEL.to_owned()));
        assert!(parse_emergency(&["EMERGENCY_ACK", "1"]).is_none());
    }

    // Derivation: the handbook's rows are the words the console reads, each once: its example is
    // read as that word, and the word with a value no entry takes is refused as the row says.
    // REQ: OA-CA-095
    #[test]
    fn the_handbook_has_every_word_as_the_console_reads_it() {
        for row in &EMERGENCY_WORDS {
            assert_eq!(parse(row.example).unwrap().verb(), row.word);
            let bad = match row.word {
                "EMERGENCY" | "EMERGENCY_LIST" => "NOT A VALUE",
                "EMERGENCY_FLIGHT" => "+",
                "EMERGENCY_CHECKED" => "3 +",
                "EMERGENCY_END" => "3",
                _ => "3 a value too long and in small letters",
            };
            let refusal = parse(&format!("{} {bad}", row.word)).unwrap_err();
            assert_eq!([refusal.as_str()], row.refusals, "{}", row.word);
        }
        let source = include_str!("emergency_console.rs");
        let verbs = source.split("fn parse_fields").next().unwrap();
        let read = |word: &str| verbs.contains(&format!("| \"{word}\"")) || word == "EMERGENCY";
        assert!(EMERGENCY_WORDS.iter().all(|row| read(row.word)));
        assert_eq!(
            verbs.matches("            | \"EMERGENCY").count() + 1,
            EMERGENCY_WORDS.len()
        );
    }
}
