//! The positions of a session and what each may act on (shell, OA-FLT-094). With no sector config
//! they are the two fixed ones of [`UNITS`], and a position may act on what is stated under its own
//! name. With one they are the config's, and a position may act on what is stated under a sector it
//! holds by the session's present sector plan. A position is named by its number, from 1, in the
//! order the config declares it; so is the sector an entry names.
//!
//! What a flight states as owner or offered sector is the sector's own, never the position's. The
//! flight feed states a unit and a sector apart (`ZDC`, `32`); the config names the two together
//! (`ZDC32`).

use crate::commands::UNITS;
use crate::sectors::SectorSession;
use crate::signin::SignInSession;
use oa_display::console::Numbers;
use std::borrow::Cow;

/// The most positions or sectors a config has, and so the largest number an entry names.
pub const MAX_NUMBER: u32 = 128;

/// The session's positions, as they are now.
#[derive(Clone, Copy, Default)]
pub struct Positions<'a> {
    /// The sectors and their positions; `None` without a sector config.
    pub sectors: Option<&'a SectorSession>,
    /// Who is signed in; `None` where the run takes no sign-in.
    pub signin: Option<&'a SignInSession>,
}

/// Who acted on a sector, for the audit record of a session with a sector config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Acted {
    pub position: [u8; 8],
    pub sector: [u8; 8],
    pub controller: Option<[u8; 8]>,
}

/// The name of a unit as the config writes it: the feed's unit and sector joined, any other name as
/// it is.
pub(crate) fn written(unit: [u8; 8]) -> [u8; 8] {
    match unit {
        [a, b, c, 0, d, e, f, g] if d != 0 => [a, b, c, d, e, f, g, 0],
        other => other,
    }
}

/// [`written`] where `joined`, the unit as it is held otherwise.
pub(crate) fn written_if(joined: bool, unit: [u8; 8]) -> [u8; 8] {
    if joined {
        written(unit)
    } else {
        unit
    }
}

/// `flight` with its units named as the config writes them where `joined`.
pub(crate) fn named_flight(mut flight: oa_flight::Flight, joined: bool) -> oa_flight::Flight {
    if joined {
        for unit in [
            &mut flight.owner,
            &mut flight.ho_to,
            &mut flight.ho_accepted_by,
        ] {
            *unit = written(*unit);
        }
    }
    flight
}

/// The sector called `name` in the form `like` is held in: a unit of the feed beside a unit of the
/// feed, so that the feed's next word of the sector is of the same one.
pub(crate) fn held_as(name: [u8; 8], like: [u8; 8]) -> [u8; 8] {
    let [a, b, c, d, e, f, g, _] = name;
    if written(like) != like && d != 0 {
        [a, b, c, 0, d, e, f, g]
    } else {
        name
    }
}

fn at<T: Copy>(list: &[T], number: u32) -> Option<T> {
    let at = usize::try_from(number.checked_sub(1)?).ok()?;
    list.get(at).copied()
}

fn number_in(list: &[[u8; 8]], name: [u8; 8]) -> Option<u32> {
    let at = list.iter().position(|held| *held == name)?;
    u32::try_from(at).ok()?.checked_add(1)
}

impl<'a> Positions<'a> {
    /// The positions of a run that holds these sectors and these sign-ins.
    #[allow(clippy::borrowed_box)]
    pub(crate) fn new(
        sectors: &'a Option<Box<SectorSession>>,
        signin: &'a Option<Box<SignInSession>>,
    ) -> Self {
        Positions {
            sectors: sectors.as_deref(),
            signin: signin.as_deref(),
        }
    }

    /// The numbers an entry of this session may name.
    pub fn numbers(&self) -> Numbers {
        let count = |list: &[[u8; 8]]| u32::try_from(list.len()).unwrap_or(MAX_NUMBER);
        match self.sectors {
            Some(sectors) => Numbers {
                positions: count(sectors.positions()),
                sectors: count(sectors.sector_names()),
            },
            None => Numbers::LOCAL,
        }
    }

    /// `line` with the name of a position or sector, typed where an entry takes its number, put as
    /// that number. A word of digits is a number; a name the config does not have is left, and the
    /// grammar refuses it. Without a sector config every line is left.
    pub fn numbered<'l>(&self, line: &'l str) -> Cow<'l, str> {
        let Some(sectors) = self.sectors else {
            return Cow::Borrowed(line);
        };
        let mut words: Vec<&str> = line.split_ascii_whitespace().collect();
        let entry = usize::from(words.first() == Some(&"PREVIEW"));
        let (at, list) = match words.get(entry..).unwrap_or(&[]) {
            ["ACTOR" | "SIGNIN" | "SIGNOUT" | "RELIEF" | "BRIEF", ..] => (1, sectors.positions()),
            ["ACCEPT" | "CANCEL", "RELIEF", ..] => (2, sectors.positions()),
            ["HO_OFFER" | "HO_ACCEPT" | "HO_TAKE" | "HO_CANCEL", ..]
            | ["PO_REQUEST" | "PO_APPROVE" | "PO_REFUSE" | "PO_CANCEL", ..] => {
                (1, sectors.sector_names())
            }
            _ => return Cow::Borrowed(line),
        };
        let at = entry.saturating_add(at);
        let number = words
            .get(at)
            .filter(|word| word.len() <= 8 && !word.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|word| {
                let mut name = [0; 8];
                name.iter_mut()
                    .zip(word.bytes())
                    .for_each(|(to, b)| *to = b);
                number_in(list, name)
            })
            .map(|number| number.to_string());
        let (Some(number), Some(word)) = (&number, words.get_mut(at)) else {
            return Cow::Borrowed(line);
        };
        *word = number;
        Cow::Owned(words.join(" "))
    }

    /// The number of the position called `name`.
    pub(crate) fn position_number(&self, name: [u8; 8]) -> Option<u32> {
        match self.sectors {
            Some(sectors) => number_in(sectors.positions(), name),
            None => number_in(&UNITS, name),
        }
    }

    /// Who is named as passing a voice word for the sector of `unit`: with a sector config the
    /// position that holds it now, else the unit as stated.
    pub(crate) fn speaker(&self, unit: [u8; 8]) -> [u8; 8] {
        let holder = self.sectors.and_then(|_| self.holder(unit));
        holder.and_then(|number| self.name(number)).unwrap_or(unit)
    }

    /// The name of position `number`.
    pub(crate) fn name(&self, number: u32) -> Option<[u8; 8]> {
        match self.sectors {
            Some(sectors) => at(sectors.positions(), number),
            None => at(&UNITS, number),
        }
    }

    /// The sector an entry means by `number`; with no config the position's own name.
    pub(crate) fn sector(&self, number: u32) -> Option<[u8; 8]> {
        match self.sectors {
            Some(sectors) => at(sectors.sector_names(), number),
            None => at(&UNITS, number),
        }
    }

    /// The number of the sector of `unit`, 0 where it is none of this session's.
    pub(crate) fn sector_number(&self, unit: [u8; 8]) -> u32 {
        match self.sectors {
            Some(sectors) => number_in(sectors.sector_names(), written(unit)),
            None => number_in(&UNITS, unit),
        }
        .unwrap_or(0)
    }

    /// `unit` as this session writes it: a feed unit as the config does, where there is one.
    pub(crate) fn written(&self, unit: [u8; 8]) -> [u8; 8] {
        written_if(self.sectors.is_some(), unit)
    }

    /// Whether `unit` is a sector of this facility.
    pub(crate) fn is_ours(&self, unit: [u8; 8]) -> bool {
        self.sector_number(unit) != 0
    }

    /// The number of the position that may act on what is stated under `unit`.
    pub(crate) fn holder(&self, unit: [u8; 8]) -> Option<u32> {
        match self.sectors {
            Some(sectors) => {
                let position = sectors.holder_of(&written(unit))?;
                number_in(sectors.positions(), position)
            }
            None => number_in(&UNITS, unit),
        }
    }

    /// Whether position `number` may act on what is stated under `unit`.
    pub(crate) fn holds(&self, number: u32, unit: [u8; 8]) -> bool {
        number != 0 && self.holder(unit) == Some(number)
    }

    /// `owner` where the position of `principal` holds it, and no unit otherwise.
    pub(crate) fn as_actor(&self, principal: u64, owner: [u8; 8]) -> [u8; 8] {
        let holds = u32::try_from(principal).is_ok_and(|number| self.holds(number, owner));
        if holds {
            owner
        } else {
            [0; 8]
        }
    }

    /// The record of `number` acting for the sector of `unit`; nothing without a sector config,
    /// whose records are as they were.
    pub(crate) fn acted(&self, number: u32, unit: [u8; 8]) -> Option<Acted> {
        self.sectors?;
        Some(Acted {
            position: self.name(number)?,
            sector: written(unit),
            controller: self.signin.and_then(|signin| signin.held_by(number)),
        })
    }
}
