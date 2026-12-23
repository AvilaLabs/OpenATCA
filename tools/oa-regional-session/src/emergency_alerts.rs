//! The emergency-code alert (shell, row w2-69, OA-CA-086, `docs/design/AURAL_ALERTS.md`): which
//! alert a track's emergency state makes, and its own words.
//!
//! The state is `oa_track_core::emergency`: the emergency the track's held Mode 3/A code states,
//! the one the ADS-B emergency status states, and the rule that combines them. The alert is one for
//! each track whose combined state is not none, identified by the aircraft and the emergency's code
//! (so a change of code is a new alert), with no grade. It stays while the state does: nothing but
//! the code (or the status) leaving the emergency value, or the track being lost, closes it. The
//! order and the words are the engine's own; ERAM shows `EMRG`, `RDOF`, `HIJK` and `LLNK` and
//! STARS `EM`, `RF`, `HJ` and `LL` in the data block in place of the code (JO 7110.65BB 5-2-3 to
//! 5-2-6), and the display draws its own words of the code beside the symbol.

use oa_track_core::emergency::{
    combine, with_stated, Emergency, EmergencyState, SOURCE_ADSB, SOURCE_CODE, SOURCE_STATED,
};

/// The words of an alert whose emergency the transponder's code states.
fn code_words(kind: Emergency) -> &'static str {
    match kind {
        Emergency::General => "EMERGENCY 7700",
        Emergency::RadioFailure => "RADIO FAILURE 7600",
        Emergency::Hijack => "HIJACK 7500",
        Emergency::UasLostLink => "UAS LOST LINK 7400",
        _ => "",
    }
}

/// The words of an alert whose emergency only the ADS-B status states (no code does, or the code
/// states a lower one): the status has no 7400, and it names no code to print.
fn adsb_words(kind: Emergency) -> &'static str {
    match kind {
        Emergency::General => "EMERGENCY ADS-B",
        Emergency::RadioFailure => "RADIO FAILURE ADS-B",
        Emergency::Hijack => "HIJACK ADS-B",
        _ => "",
    }
}

/// The words of the alert of `state`, where the transponder's own code states `code`: the code's
/// words when the code states the emergency that stands, the ADS-B words when only the status does.
pub fn alert_words(state: EmergencyState, code: Emergency) -> &'static str {
    if state.sources & SOURCE_CODE != 0 && code == state.kind {
        code_words(state.kind)
    } else {
        adsb_words(state.kind)
    }
}

/// The position that states what stands names the alert when a controller's mark states it and the
/// transponder's code does not (OA-CA-096): the alert's words are then [`STATED_WORDS`] and this
/// position. `None` otherwise, and the words are [`alert_words`].
pub fn stated_position(state: EmergencyState, code: Emergency, by: &[u8; 8]) -> Option<&str> {
    let code_states_it = state.sources & SOURCE_CODE != 0 && code == state.kind;
    if state.sources & SOURCE_STATED == 0 || state.kind != Emergency::General || code_states_it {
        return None;
    }
    Some(crate::emergency_marks::name_text(by))
}

/// What goes before the position of an emergency a controller states.
pub const STATED_WORDS: &str = "EMERGENCY STATED";

/// The words of the alert of a track that only its code `code` states an emergency for; empty for a
/// code that states none.
pub fn code_alert_words(code: u16) -> &'static str {
    let kind = oa_track_core::emergency::emergency_of_code(code);
    state_of(kind, Emergency::None).map_or("", |state| alert_words(state, kind))
}

/// The alert one aircraft makes from the emergency its transponder's code `code` states and the one
/// its ADS-B status states (`adsb`, as the code of the same meaning, 7700, 7600 or 7500; a value
/// that states none is none): the code that stands, the sources in `AlertRecord::state` and the
/// words. `None` when neither states one. Codes only, so a caller needs no emergency types.
pub fn alert_of_codes(code: u16, adsb: u16) -> Option<(u16, u8, &'static str)> {
    use oa_track_core::emergency::emergency_of_code;
    let (held, status) = (emergency_of_code(code), emergency_of_code(adsb));
    let state = state_of(held, status)?;
    Some((
        state.kind.code(),
        alert_sources(state),
        alert_words(state, held),
    ))
}

/// [`alert_of_codes`] for an aircraft a controller has marked at the position `by`, squawking
/// `code`: the code that stands, the sources, the words and whether it is listed acknowledged.
pub fn alert_of_mark(code: u16, by: [u8; 8]) -> Option<(u16, u8, String, bool)> {
    use oa_track_core::emergency::emergency_of_code;
    let sources = state_of(emergency_of_code(code), Emergency::None);
    let held = emergency_of_code(code);
    let (state, held, quiet) = standing(sources.map(|state| (state, held)), true, |_| false)?;
    let words = stated_position(state, held, &by).map_or_else(
        || alert_words(state, held).to_owned(),
        |position| format!("{STATED_WORDS} {position}"),
    );
    Some((state.kind.code(), alert_sources(state), words, quiet))
}

/// The `AlertRecord::state` of the alert: the sources that state the emergency.
pub fn alert_sources(state: EmergencyState) -> u8 {
    (if state.sources & SOURCE_CODE != 0 {
        oa_display_interface::EMERGENCY_SOURCE_CODE
    } else {
        0
    }) | (if state.sources & SOURCE_ADSB != 0 {
        oa_display_interface::EMERGENCY_SOURCE_ADSB
    } else {
        0
    }) | (if state.sources & SOURCE_STATED != 0 {
        oa_display_interface::EMERGENCY_SOURCE_CONTROLLER
    } else {
        0
    })
}

/// The radio failure or lost link the code or the ADS-B status states of an aircraft that a
/// controller has marked (OA-CA-096): the mark's general emergency does not take its place, since
/// the controller has to know that the pilot cannot hear. `None` when neither states one, or a
/// hijack stands over both.
pub fn unheard(held: Emergency, adsb: Emergency) -> Option<(EmergencyState, Emergency)> {
    if held == Emergency::Hijack || adsb == Emergency::Hijack {
        return None;
    }
    let lost = |kind| matches!(kind, Emergency::RadioFailure | Emergency::UasLostLink);
    let only = |kind| if lost(kind) { kind } else { Emergency::None };
    state_of(only(held), only(adsb)).map(|state| (state, only(held)))
}

/// What stands for one aircraft (OA-CA-094, 096): `sources` is the emergency its code and ADS-B
/// status state with what the code states, `marked` a controller's mark and `acknowledged`
/// whether the standing code is acknowledged by command. Gives the state, what the code states
/// and whether the alert is listed acknowledged; `None` with no emergency.
pub fn standing(
    sources: Option<(EmergencyState, Emergency)>,
    marked: bool,
    acknowledged: impl Fn(u16) -> bool,
) -> Option<(EmergencyState, Emergency, bool)> {
    let held = sources.map_or(Emergency::None, |(_, held)| held);
    let state = with_stated(sources.map(|(state, _)| state), marked)?;
    // A mark is its entry's acknowledgment of what it states, a general emergency: a source that
    // raises a higher one is a new alert, which sounds.
    let quiet = (marked && state.kind == Emergency::General) || acknowledged(state.kind.code());
    Some((state, held, quiet))
}

/// One track's emergency, from the emergency its held code states and the one its ADS-B status
/// states.
pub fn state_of(code: Emergency, adsb: Emergency) -> Option<EmergencyState> {
    combine(code, adsb)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // Derivation: every combination the two sources can make has words, the code's when the code
    // states what stands and the ADS-B's when only the status does; none states an emergency
    // without words, and a state of none has no alert.
    // REQ: OA-CA-086
    #[test]
    fn every_stated_emergency_has_words_that_name_its_source() {
        use Emergency::*;
        let kinds = [None, UasLostLink, RadioFailure, General, Hijack];
        for code in kinds {
            for adsb in [None, RadioFailure, General, Hijack] {
                let Some(state) = state_of(code, adsb) else {
                    assert_eq!((code, adsb), (None, None));
                    continue;
                };
                let words = alert_words(state, code);
                assert!(!words.is_empty(), "{code:?} {adsb:?}");
                assert_eq!(
                    words.ends_with("ADS-B"),
                    code != state.kind,
                    "{code:?} {adsb:?}"
                );
                if code == state.kind {
                    assert!(words.ends_with(&format!("{:04o}", state.kind.code())));
                }
            }
        }
        // A status can never state 7400 (the status has no such value).
        assert_eq!(adsb_words(UasLostLink), "");
    }

    // Derivation: the alert of two codes is the one of the higher of the two, the sources are every
    // one that states an emergency, and the words are the code's when the code stands and the
    // status's when it does not; neither stating one has no alert.
    // REQ: OA-CA-086
    #[test]
    fn the_alert_of_a_code_and_a_status_names_what_stands_and_who_states_it() {
        let (code, adsb) = (
            oa_display_interface::EMERGENCY_SOURCE_CODE,
            oa_display_interface::EMERGENCY_SOURCE_ADSB,
        );
        for (held, status, want) in [
            (0o1200, 0o1200, None),
            (0o7700, 0o1200, Some((0o7700, code, "EMERGENCY 7700"))),
            (0o1200, 0o7700, Some((0o7700, adsb, "EMERGENCY ADS-B"))),
            (
                0o7600,
                0o7600,
                Some((0o7600, code | adsb, "RADIO FAILURE 7600")),
            ),
            (0o7600, 0o7500, Some((0o7500, code | adsb, "HIJACK ADS-B"))),
            (0o7500, 0o7600, Some((0o7500, code | adsb, "HIJACK 7500"))),
            (
                0o7400,
                0o7700,
                Some((0o7700, code | adsb, "EMERGENCY ADS-B")),
            ),
            (0o7400, 0o1200, Some((0o7400, code, "UAS LOST LINK 7400"))),
        ] {
            assert_eq!(alert_of_codes(held, status), want, "{held:o} {status:o}");
        }
    }

    #[test]
    fn the_sources_are_published_as_the_interfaces_bits() {
        let both = state_of(Emergency::General, Emergency::Hijack).unwrap();
        assert_eq!(alert_sources(both), 3);
        assert_eq!(
            alert_sources(state_of(Emergency::General, Emergency::None).unwrap()),
            1
        );
        assert_eq!(
            alert_sources(state_of(Emergency::None, Emergency::General).unwrap()),
            2
        );
        assert_eq!(SOURCE_ADSB, oa_display_interface::EMERGENCY_SOURCE_ADSB);
        assert_eq!(SOURCE_CODE, oa_display_interface::EMERGENCY_SOURCE_CODE);
    }
}
