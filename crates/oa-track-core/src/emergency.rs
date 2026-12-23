//! Emergency transponder codes and the ADS-B emergency status, and how the two combine
//! (row w2-69, OA-TRK-460, `docs/design/AURAL_ALERTS.md`). Pure: a function of its arguments, no
//! clock, no allocation.
//!
//! Public source of the codes: FAA JO 7110.65BB 5-2-3 (7700), 5-2-4 (7600), 5-2-5 and 10-2-6
//! (7500) and 5-2-6 (7400). The order names the words ERAM and STARS show in place of the code
//! (`EMRG`/`EM`, `RDOF`/`RF`, `HIJK`/`HJ`, `LLNK`/`LL`); it says nothing of a sound or of how an
//! alert is acknowledged.

use crate::types::{ident_conflict_emergency, NO_IDENT};

/// Mode 3/A code of a UAS that lost its control link (JO 7110.65BB 5-2-6).
pub const CODE_UAS_LOST_LINK: u16 = 0o7400;
/// Mode 3/A code of radio failure (5-2-4).
pub const CODE_RADIO_FAILURE: u16 = 0o7600;
/// Mode 3/A code of a general emergency (5-2-3).
pub const CODE_GENERAL: u16 = 0o7700;
/// Mode 3/A code of hijack or unlawful interference (5-2-5).
pub const CODE_HIJACK: u16 = 0o7500;

/// Which emergency. The numbers are the precedence, least first: when two sources name different
/// emergencies the larger stands. The order of 7600, 7700 and 7500 is the order the tracker's
/// same-time code conflict already keeps (`ident_conflict_level`); 7400 is below them because the
/// lost-link procedure is programmed into the aircraft (5-2-6) and the other three ask the
/// controller to act.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Emergency {
    None = 0,
    UasLostLink = 1,
    RadioFailure = 2,
    General = 3,
    Hijack = 4,
}

impl Emergency {
    /// The Mode 3/A code of the emergency, or [`NO_IDENT`] for none.
    pub const fn code(self) -> u16 {
        match self {
            Self::None => NO_IDENT,
            Self::UasLostLink => CODE_UAS_LOST_LINK,
            Self::RadioFailure => CODE_RADIO_FAILURE,
            Self::General => CODE_GENERAL,
            Self::Hijack => CODE_HIJACK,
        }
    }

    /// The emergency of the number [`Emergency::None`] to [`Emergency::Hijack`] stand for.
    pub const fn from_number(n: u8) -> Self {
        match n {
            1 => Self::UasLostLink,
            2 => Self::RadioFailure,
            3 => Self::General,
            4 => Self::Hijack,
            _ => Self::None,
        }
    }
}

/// The emergency a Mode 3/A code states, or none.
pub const fn emergency_of_code(code: u16) -> Emergency {
    match code {
        CODE_UAS_LOST_LINK => Emergency::UasLostLink,
        CODE_RADIO_FAILURE => Emergency::RadioFailure,
        CODE_GENERAL => Emergency::General,
        CODE_HIJACK => Emergency::Hijack,
        _ => Emergency::None,
    }
}

/// The emergency a track's held code and conflict level state. A same-time conflict keeps the
/// emergency code among the conflicting ones (`ident_conflict_level`), so the conflict never hides
/// it; the held code is then [`NO_IDENT`] and the level carries the emergency.
pub fn emergency_of_held(code: u16, conflict_level: u8) -> Emergency {
    if conflict_level != 0 {
        emergency_of_code(ident_conflict_emergency(conflict_level))
    } else {
        emergency_of_code(code)
    }
}

/// ADS-B emergency/priority status (DO-260B, type code 28 subtype 1; the readsb `emergency`
/// key): 0 none, 1 general emergency, 2 lifeguard or medical, 3 minimum fuel, 4 no
/// communications, 5 unlawful interference, 6 downed aircraft, 7 reserved.
///
/// Mapped to the emergency a Mode 3/A code of the same meaning states: general and downed aircraft
/// to 7700, no communications to 7600, unlawful interference to 7500. Lifeguard and minimum fuel
/// are priority statuses, not emergencies: no Mode 3/A code stands for them and no public source
/// says ERAM or STARS flag them, so they raise nothing. Reserved raises nothing.
pub const fn emergency_of_adsb_status(status: u8) -> Emergency {
    match status {
        1 | 6 => Emergency::General,
        4 => Emergency::RadioFailure,
        5 => Emergency::Hijack,
        _ => Emergency::None,
    }
}

/// The emergency came from the transponder's Mode 3/A code.
pub const SOURCE_CODE: u8 = 1;
/// The emergency came from the ADS-B emergency status.
pub const SOURCE_ADSB: u8 = 2;
/// A controller stated the emergency (OA-CA-094): a pilot may declare one by voice and squawk
/// nothing (JO 7110.65BB 10-2-5 a).
pub const SOURCE_STATED: u8 = 4;

/// The emergency of one track now and which sources state one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyState {
    pub kind: Emergency,
    /// [`SOURCE_CODE`], [`SOURCE_ADSB`] and [`SOURCE_STATED`] bits: every source that states an
    /// emergency.
    pub sources: u8,
}

/// Combines the two independent sources. Either one raises the emergency (so an aircraft whose
/// transponder shows no code, or whose report carries no status, is still flagged by the other);
/// where both state one and differ, the higher precedence stands, so one source can never lower
/// what the other states. The sources are not required to agree: a disagreement is itself
/// information the controller is told of by the larger. `None` when neither states one.
pub const fn combine(code: Emergency, adsb: Emergency) -> Option<EmergencyState> {
    let kind = if code as u8 >= adsb as u8 { code } else { adsb };
    if kind as u8 == Emergency::None as u8 {
        return None;
    }
    let mut sources = 0;
    if code as u8 != 0 {
        sources |= SOURCE_CODE;
    }
    if adsb as u8 != 0 {
        sources |= SOURCE_ADSB;
    }
    Some(EmergencyState { kind, sources })
}

/// Adds a controller's statement to what the code and the status state: the same emergency from a
/// third source. It ranks as a general emergency (7700), so it raises a lower one to that and leaves
/// a higher one (7500) standing; no source lowers another. `None` when none of the three states one.
pub const fn with_stated(state: Option<EmergencyState>, stated: bool) -> Option<EmergencyState> {
    if !stated {
        return state;
    }
    let (kind, sources) = match state {
        Some(s) => (s.kind, s.sources),
        None => (Emergency::None, 0),
    };
    let kind = if kind as u8 > Emergency::General as u8 {
        kind
    } else {
        Emergency::General
    };
    Some(EmergencyState {
        kind,
        sources: sources | SOURCE_STATED,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ident_conflict_level, ident_conflict_rank};

    // REQ: OA-TRK-460
    #[test]
    fn each_code_states_its_emergency_and_no_other_does() {
        for (code, kind) in [
            (0o7400, Emergency::UasLostLink),
            (0o7600, Emergency::RadioFailure),
            (0o7700, Emergency::General),
            (0o7500, Emergency::Hijack),
        ] {
            assert_eq!(emergency_of_code(code), kind);
            assert_eq!(kind.code(), code);
            assert_eq!(Emergency::from_number(kind as u8), kind);
        }
        // The codes either side of each, and the VFR and discrete ones, are ordinary.
        for code in [
            0o7401, 0o7377, 0o7501, 0o7601, 0o7701, 0o7777, 0o1200, 0, NO_IDENT,
        ] {
            assert_eq!(emergency_of_code(code), Emergency::None, "{code:o}");
        }
        assert_eq!(Emergency::None.code(), NO_IDENT);
        assert_eq!(Emergency::from_number(9), Emergency::None);
    }

    // REQ: OA-TRK-460
    #[test]
    fn a_same_time_conflict_never_hides_an_emergency() {
        for code in [0o7400, 0o7600, 0o7700, 0o7500] {
            let level = ident_conflict_level(code);
            assert_eq!(
                emergency_of_held(NO_IDENT, level),
                emergency_of_code(code),
                "{code:o}"
            );
        }
        // A conflict of ordinary codes states none; a held ordinary or emergency code states its own.
        assert_eq!(emergency_of_held(NO_IDENT, 1), Emergency::None);
        assert_eq!(emergency_of_held(NO_IDENT, 0), Emergency::None);
        assert_eq!(emergency_of_held(0o7700, 0), Emergency::General);
        assert_eq!(emergency_of_held(0o2000, 0), Emergency::None);
    }

    // REQ: OA-TRK-460
    #[test]
    fn the_precedence_is_the_trackers_conflict_order() {
        assert!(Emergency::Hijack > Emergency::General);
        assert!(Emergency::General > Emergency::RadioFailure);
        assert!(Emergency::RadioFailure > Emergency::UasLostLink);
        assert!(Emergency::UasLostLink > Emergency::None);
        // The conflict levels are numbered in the order they were added (7400 last, to leave the
        // recorded numbers alone), so their precedence is the rank, which is this order.
        let rank = |code| ident_conflict_rank(ident_conflict_level(code));
        assert!(rank(0o7500) > rank(0o7700));
        assert!(rank(0o7700) > rank(0o7600));
        assert!(rank(0o7600) > rank(0o7400));
        assert!(rank(0o7400) > rank(0o2000));
        for (a, b) in [
            (0o7500, 0o7700),
            (0o7700, 0o7600),
            (0o7600, 0o7400),
            (0o7400, 0o2000),
        ] {
            let (a, b) = (emergency_of_code(a), emergency_of_code(b));
            assert!(a > b);
        }
    }

    // REQ: OA-TRK-460
    #[test]
    fn the_adsb_statuses_map_as_the_codes_of_the_same_meaning() {
        let want = [
            Emergency::None,         // 0 none
            Emergency::General,      // 1 general emergency
            Emergency::None,         // 2 lifeguard, medical: priority, not an emergency
            Emergency::None,         // 3 minimum fuel: priority, not an emergency
            Emergency::RadioFailure, // 4 no communications
            Emergency::Hijack,       // 5 unlawful interference
            Emergency::General,      // 6 downed aircraft
            Emergency::None,         // 7 reserved
        ];
        for (status, kind) in want.into_iter().enumerate() {
            assert_eq!(emergency_of_adsb_status(status as u8), kind, "{status}");
        }
        assert_eq!(emergency_of_adsb_status(8), Emergency::None);
        assert_eq!(emergency_of_adsb_status(255), Emergency::None);
    }

    // Derivation: a statement ranks as 7700 (10-2-5 a), so it stands over 7400 and 7600, under 7500,
    // and equal to 7700; every source that states one is named.
    // REQ: OA-CA-094
    #[test]
    fn a_stated_emergency_ranks_as_general_and_lowers_nothing() {
        use Emergency::*;
        let all = [None, UasLostLink, RadioFailure, General, Hijack];
        for code in all {
            for adsb in all {
                let two = combine(code, adsb);
                assert_eq!(with_stated(two, false), two);
                let had = two.map_or(0, |s| s.sources);
                assert_eq!(
                    with_stated(two, true).map(|s| (s.kind, s.sources)),
                    Some((code.max(adsb).max(General), had | SOURCE_STATED))
                );
            }
        }
    }

    // REQ: OA-TRK-460
    #[test]
    fn two_sources_combine_by_either_raising_and_the_higher_standing() {
        use Emergency::*;
        assert_eq!(combine(None, None), Option::None);
        let only = |kind, sources| Some(EmergencyState { kind, sources });
        assert_eq!(combine(General, None), only(General, SOURCE_CODE));
        assert_eq!(combine(None, Hijack), only(Hijack, SOURCE_ADSB));
        assert_eq!(
            combine(General, General),
            only(General, SOURCE_CODE | SOURCE_ADSB)
        );
        // Disagreement: the higher stands whichever source it came from, and both are named.
        assert_eq!(
            combine(General, Hijack),
            only(Hijack, SOURCE_CODE | SOURCE_ADSB)
        );
        assert_eq!(
            combine(Hijack, RadioFailure),
            only(Hijack, SOURCE_CODE | SOURCE_ADSB)
        );
        // Never lowered by the other source.
        for a in [None, UasLostLink, RadioFailure, General, Hijack] {
            for b in [None, UasLostLink, RadioFailure, General, Hijack] {
                let got = combine(a, b).map_or(None, |s| s.kind);
                assert_eq!(got, a.max(b));
            }
        }
    }
}
