//! Console grammar for sectors (shell). The line is read into plain data here; the session
//! resolves the clock and the version (`crate::operator`) and takes the command on its audit chain
//! (`crate::sectors`).
//!
//! ```text
//! SECTORS
//! SECTORS MOVE ZAU25,ZAU26 TO POS2
//! SECTORS UNDO
//! SECTORS PLAN MOVE ZAU25,ZAU26 TO POS2
//! CUTOVER ZAU25
//! ROLLBACK ZAU25
//! ```
//!
//! Names are one to eight capital letters or digits. A move names one or more sectors, separated
//! by commas and no spaces, at most as many as the library registers.

use crate::sectors::{parse_name, Source};
use oa_sector_plan::{PositionId, SectorId, MAX_SECTORS};

/// The sectors a move names, in fixed storage so a console action stays plain `Copy` data.
// A7.2: cold struct, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectorNames {
    len: usize,
    names: [SectorId; MAX_SECTORS],
}

impl SectorNames {
    /// Adds `name` as the next sector of a move, or refuses when the move names more than the
    /// library registers.
    pub(crate) fn push(&mut self, name: SectorId) -> Result<(), String> {
        let slot = self
            .names
            .get_mut(self.len)
            .ok_or_else(|| format!("MOVE names more than {MAX_SECTORS} sectors"))?;
        *slot = name;
        self.len = self.len.saturating_add(1);
        Ok(())
    }

    /// A list of no names.
    pub(crate) const fn empty() -> Self {
        Self {
            len: 0,
            names: [[0; 8]; MAX_SECTORS],
        }
    }

    /// The names, in the order typed.
    pub fn as_slice(&self) -> &[SectorId] {
        self.names.get(..self.len).unwrap_or(&[])
    }
}

/// One console sector command.
// A7.2: cold enum, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectorAction {
    /// Every sector with its position and the version.
    List,
    Move {
        sectors: SectorNames,
        to: PositionId,
    },
    Undo,
    /// What a move would do, changing nothing.
    Plan {
        sectors: SectorNames,
        to: PositionId,
    },
    /// The order `CUTOVER` or `ROLLBACK` for one sector of a switch-over session (OA-MIG-503).
    Source {
        sector: SectorId,
        to: Source,
        /// The callsigns whose differences from legacy a cutover accepts (OA-MIG-505).
        accept: SectorNames,
    },
}

const USAGE: &str = "SECTORS takes no argument, MOVE a,b TO p, UNDO or PLAN MOVE a,b TO p";

/// The sector command in `fields` (the line split on white space), or `None` when the first field
/// is not `SECTORS`, `CUTOVER` or `ROLLBACK`.
pub fn parse_sectors(fields: &[&str]) -> Option<Result<SectorAction, String>> {
    let (verb, rest) = fields.split_first()?;
    match *verb {
        "SECTORS" => Some(parse_rest(rest)),
        "CUTOVER" => Some(parse_source(rest, Source::OpenAtca)),
        "ROLLBACK" => Some(parse_source(rest, Source::Legacy)),
        _ => None,
    }
}

fn parse_source(rest: &[&str], to: Source) -> Result<SectorAction, String> {
    let mut accept = SectorNames::empty();
    let name =
        match (rest, to) {
            ([name], _) => name,
            ([name, "ACCEPT", names @ ..], Source::OpenAtca) if !names.is_empty() => {
                for name in names {
                    accept.push(parse_name(name)?)?;
                }
                name
            }
            _ => return Err(
                "CUTOVER takes a sector and may take ACCEPT callsign...; ROLLBACK takes a sector"
                    .to_owned(),
            ),
        };
    Ok(SectorAction::Source {
        sector: parse_name(name)?,
        to,
        accept,
    })
}

fn parse_rest(rest: &[&str]) -> Result<SectorAction, String> {
    match rest {
        [] => Ok(SectorAction::List),
        ["UNDO"] => Ok(SectorAction::Undo),
        ["MOVE", tail @ ..] => {
            let (sectors, to) = parse_move(tail)?;
            Ok(SectorAction::Move { sectors, to })
        }
        ["PLAN", "MOVE", tail @ ..] => {
            let (sectors, to) = parse_move(tail)?;
            Ok(SectorAction::Plan { sectors, to })
        }
        _ => Err(USAGE.into()),
    }
}

fn parse_move(words: &[&str]) -> Result<(SectorNames, PositionId), String> {
    let [list, "TO", position] = words else {
        return Err("MOVE is MOVE sector,sector TO position".into());
    };
    let mut sectors = SectorNames::empty();
    for name in list.split(',') {
        sectors.push(parse_name(name)?)?;
    }
    Ok((sectors, parse_name(position)?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn parse(line: &str) -> Result<SectorAction, String> {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        parse_sectors(&fields).expect("a sectors verb")
    }

    fn names(list: &[&[u8; 8]]) -> SectorNames {
        let mut out = SectorNames {
            len: list.len(),
            names: [[0; 8]; MAX_SECTORS],
        };
        for (slot, name) in out.names.iter_mut().zip(list) {
            *slot = **name;
        }
        out
    }

    // REQ: OA-MIG-505
    #[test]
    fn accept_names_the_flights_and_only_a_cutover_takes_it() {
        let parsed = parse("CUTOVER ZAU25 ACCEPT AAL1 UAL2").unwrap();
        let SectorAction::Source { accept, .. } = parsed else {
            panic!("{parsed:?}");
        };
        assert_eq!(accept.as_slice(), [*b"AAL1\0\0\0\0", *b"UAL2\0\0\0\0"]);
        assert!(parse("ROLLBACK ZAU25 ACCEPT AAL1").is_err());
        assert!(parse("CUTOVER ZAU25 ACCEPT").is_err());
    }

    // REQ: OA-FLT-063
    #[test]
    fn every_sector_form_reads_into_its_fields() {
        assert_eq!(parse("SECTORS").unwrap(), SectorAction::List);
        assert_eq!(parse("SECTORS UNDO").unwrap(), SectorAction::Undo);
        assert_eq!(
            parse("SECTORS MOVE ZAU25,ZAU26 TO POS2").unwrap(),
            SectorAction::Move {
                sectors: names(&[b"ZAU25\0\0\0", b"ZAU26\0\0\0"]),
                to: *b"POS2\0\0\0\0"
            }
        );
        assert_eq!(
            parse("SECTORS PLAN MOVE A1 TO ABCDEFG8").unwrap(),
            SectorAction::Plan {
                sectors: names(&[b"A1\0\0\0\0\0\0"]),
                to: *b"ABCDEFG8"
            }
        );
        assert!(parse_sectors(&["HOLDS"]).is_none());
        assert!(parse_sectors(&[]).is_none());
    }

    // Derivation: each line is one fault from a good command: a sector list with an empty name at
    // the front, the back and the middle, a lower case name, a name of nine characters, a missing
    // TO, a missing position, a word the grammar does not have, and 129 sectors against the limit
    // of 128.
    // REQ: OA-FLT-063
    #[test]
    fn each_fault_in_a_sector_line_is_refused_with_its_reason() {
        let name = |text: &str| format!("{text} is not one to eight capital letters or digits");
        let move_form = "MOVE is MOVE sector,sector TO position";
        let bad = [
            ("SECTORS MOVE ,A TO P", name("")),
            ("SECTORS MOVE A, TO P", name("")),
            ("SECTORS MOVE A,,B TO P", name("")),
            ("SECTORS MOVE a TO P", name("a")),
            ("SECTORS MOVE ABCDEFGHI TO P", name("ABCDEFGHI")),
            ("SECTORS MOVE A TO p", name("p")),
            ("SECTORS MOVE A P", move_form.to_owned()),
            ("SECTORS MOVE A TO", move_form.to_owned()),
            ("SECTORS MOVE A TO P Q", move_form.to_owned()),
            ("SECTORS PLAN A TO P", USAGE.to_owned()),
            ("SECTORS PLAN MOVE A", move_form.to_owned()),
            ("SECTORS UNDO NOW", USAGE.to_owned()),
            ("SECTORS LIST", USAGE.to_owned()),
        ];
        for (line, reason) in bad {
            assert_eq!(parse(line).unwrap_err(), reason, "{line}");
        }
        let names = |n: usize| {
            (0..n)
                .map(|i| format!("S{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert!(parse(&format!("SECTORS MOVE {} TO P", names(128))).is_ok());
        assert_eq!(
            parse(&format!("SECTORS MOVE {} TO P", names(129))).unwrap_err(),
            "MOVE names more than 128 sectors"
        );
    }
}
