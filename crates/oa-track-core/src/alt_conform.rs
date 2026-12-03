//! Altitude conformance (a level bust): one track's altitude against its assigned or interim
//! altitude. Pure and fixed-width: the caller keeps one [`AltConformMem`] per track and feeds it
//! each altitude update; nothing here allocates or reads a clock.
//!
//! The values are placeholders. The repository's references (`refs/`, `docs/`) carry no FAA
//! tolerance or ERAM conformance timing, so both are marked GUESS below.

/// GUESS: how far from the reference altitude a track may be and still conform, feet. A
/// placeholder; the FAA value is not in the repository's references.
pub const ALT_CONFORM_TOLERANCE_FT: u32 = 300;

/// GUESS: consecutive updates a state must hold before it counts (level to arm, off-altitude to
/// alert), to keep one noisy altitude from alerting or arming. A placeholder.
pub const ALT_CONFORM_HOLD_UPDATES: u8 = 2;

/// What one update decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltConform {
    /// No assigned or interim altitude, or no altitude measurement ever: nothing to judge.
    NoReference,
    /// A reference exists but the track has not yet been level at it (a climb or descent to a
    /// newly assigned altitude): never alerted.
    Converging,
    /// Level at the reference, within tolerance.
    Level,
    /// Was level, is now outside tolerance, but not yet for the hold (or moving back toward it).
    Departing,
    /// A level bust: was level, left the reference by more than the tolerance for the hold,
    /// not moving toward it. Holds until the track is within tolerance or the reference changes.
    Deviation,
}

impl AltConform {
    /// True for the one state that is shown to the controller and counted.
    pub const fn is_alert(self) -> bool {
        matches!(self, AltConform::Deviation)
    }
}

/// Per-track memory: 16 bytes, plain data, zero is the empty state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AltConformMem {
    /// The reference the memory was built against; a different one resets the memory.
    reference_ft: i32,
    /// The last altitude seen, the history the toward-the-reference test needs.
    last_alt_ft: i32,
    has_reference: bool,
    has_last: bool,
    /// The track has held within tolerance for the hold at this reference.
    armed: bool,
    alerted: bool,
    /// Consecutive within-tolerance updates while not armed.
    level_run: u8,
    /// Consecutive off-altitude, not-approaching updates while armed.
    off_run: u8,
}

/// The reference altitude: the interim one when set, else the assigned one.
pub const fn reference_altitude(assigned: Option<i32>, interim: Option<i32>) -> Option<i32> {
    match interim {
        Some(_) => interim,
        None => assigned,
    }
}

/// Folds one update into `mem` and returns the state. `alt_ft` is the track altitude (`None` when
/// unknown: the memory and the last state are kept, so a dropout neither raises nor clears an
/// alert). A new reference altitude clears the memory and any alert.
pub fn altitude_conform(
    mem: &mut AltConformMem,
    alt_ft: Option<i32>,
    assigned: Option<i32>,
    interim: Option<i32>,
) -> AltConform {
    let Some(reference) = reference_altitude(assigned, interim) else {
        *mem = AltConformMem::default();
        return AltConform::NoReference;
    };
    if !mem.has_reference || mem.reference_ft != reference {
        *mem = AltConformMem {
            reference_ft: reference,
            has_reference: true,
            ..AltConformMem::default()
        };
    }
    let Some(alt) = alt_ft else {
        return state_of(mem);
    };
    let err = alt.abs_diff(reference);
    let toward = mem.has_last && err < mem.last_alt_ft.abs_diff(reference);
    mem.last_alt_ft = alt;
    mem.has_last = true;
    if err <= ALT_CONFORM_TOLERANCE_FT {
        mem.off_run = 0;
        mem.alerted = false;
        if !mem.armed {
            mem.level_run = mem.level_run.saturating_add(1);
            mem.armed = mem.level_run >= ALT_CONFORM_HOLD_UPDATES;
        }
    } else if mem.armed {
        if toward {
            mem.off_run = 0;
        } else {
            mem.off_run = mem.off_run.saturating_add(1);
            if mem.off_run >= ALT_CONFORM_HOLD_UPDATES {
                mem.alerted = true;
            }
        }
    } else {
        mem.level_run = 0;
    }
    state_of(mem)
}

fn state_of(mem: &AltConformMem) -> AltConform {
    if !mem.has_reference {
        AltConform::NoReference
    } else if mem.alerted {
        AltConform::Deviation
    } else if !mem.armed {
        AltConform::Converging
    } else if mem.last_alt_ft.abs_diff(mem.reference_ft) > ALT_CONFORM_TOLERANCE_FT {
        // An armed track has a last altitude, and its off-altitude run is above zero only while
        // that altitude is outside the tolerance.
        AltConform::Departing
    } else {
        AltConform::Level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mem: &mut AltConformMem, alts: &[i32], a: Option<i32>, i: Option<i32>) -> AltConform {
        let mut last = AltConform::NoReference;
        for &alt in alts {
            last = altitude_conform(mem, Some(alt), a, i);
        }
        last
    }

    // REQ: OA-DSP-118
    #[test]
    fn no_reference_is_never_judged() {
        let mut m = AltConformMem::default();
        assert_eq!(
            run(&mut m, &[10_000, 14_000], None, None),
            AltConform::NoReference
        );
        assert_eq!(m, AltConformMem::default());
    }

    // REQ: OA-DSP-118
    #[test]
    fn level_then_leaving_alerts_after_the_hold() {
        let mut m = AltConformMem::default();
        let a = Some(10_000);
        assert_eq!(run(&mut m, &[10_000], a, None), AltConform::Converging);
        assert_eq!(run(&mut m, &[10_050], a, None), AltConform::Level);
        assert_eq!(run(&mut m, &[10_400], a, None), AltConform::Departing);
        assert_eq!(run(&mut m, &[10_600], a, None), AltConform::Deviation);
        // The deviation is the one state that alerts.
        assert!(AltConform::Deviation.is_alert());
        for quiet in [
            AltConform::NoReference,
            AltConform::Converging,
            AltConform::Level,
            AltConform::Departing,
        ] {
            assert!(!quiet.is_alert(), "{quiet:?}");
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn one_noisy_update_does_not_alert() {
        let mut m = AltConformMem::default();
        let a = Some(10_000);
        run(&mut m, &[10_000, 10_000], a, None);
        assert_eq!(run(&mut m, &[10_500], a, None), AltConform::Departing);
        assert_eq!(run(&mut m, &[10_100], a, None), AltConform::Level);
        assert_eq!(run(&mut m, &[10_500], a, None), AltConform::Departing);
    }

    // REQ: OA-DSP-118
    #[test]
    fn tolerance_edge_conforms() {
        let mut m = AltConformMem::default();
        let a = Some(10_000);
        let edge = 10_000 + ALT_CONFORM_TOLERANCE_FT as i32;
        assert_eq!(
            run(&mut m, &[10_000, 10_000, edge, edge, edge], a, None),
            AltConform::Level
        );
        assert_eq!(
            run(&mut m, &[edge + 1, edge + 1], a, None),
            AltConform::Deviation
        );
    }

    // REQ: OA-DSP-118
    #[test]
    fn alert_clears_on_return_and_on_new_assignment() {
        let mut m = AltConformMem::default();
        let a = Some(10_000);
        run(&mut m, &[10_000, 10_000, 10_800, 11_000], a, None);
        // Moving back toward it keeps the alert until within tolerance.
        assert_eq!(run(&mut m, &[10_600], a, None), AltConform::Deviation);
        assert_eq!(run(&mut m, &[10_200], a, None), AltConform::Level);
        // Alert again, then a new assignment clears it.
        assert_eq!(
            run(&mut m, &[11_000, 11_100], a, None),
            AltConform::Deviation
        );
        assert_eq!(
            run(&mut m, &[11_100], Some(12_000), None),
            AltConform::Converging
        );
    }

    // REQ: OA-DSP-118
    #[test]
    fn climb_to_a_new_altitude_is_not_alerted() {
        let mut m = AltConformMem::default();
        run(&mut m, &[10_000, 10_000], Some(10_000), None);
        let a = Some(14_000);
        for alt in [10_500, 11_000, 12_000, 13_000, 13_500] {
            assert!(!altitude_conform(&mut m, Some(alt), a, None).is_alert());
        }
        assert_eq!(run(&mut m, &[13_900, 14_000], a, None), AltConform::Level);
        // After arrival, leaving it alerts.
        assert_eq!(
            run(&mut m, &[14_700, 14_900], a, None),
            AltConform::Deviation
        );
    }

    // REQ: OA-DSP-118
    #[test]
    fn stalled_short_of_a_new_altitude_never_armed_never_alerts() {
        let mut m = AltConformMem::default();
        run(&mut m, &[10_000, 10_000], Some(10_000), None);
        for _ in 0..20 {
            assert_eq!(
                altitude_conform(&mut m, Some(11_000), Some(14_000), None),
                AltConform::Converging
            );
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn interim_altitude_is_the_reference_when_set() {
        let mut m = AltConformMem::default();
        let (a, i) = (Some(14_000), Some(11_000));
        assert_eq!(reference_altitude(a, i), i);
        assert_eq!(reference_altitude(a, None), a);
        run(&mut m, &[11_000, 11_000], a, i);
        // Level at the interim but 3000 ft under the assigned: conforming.
        assert_eq!(run(&mut m, &[11_000], a, i), AltConform::Level);
        assert_eq!(run(&mut m, &[11_600, 11_700], a, i), AltConform::Deviation);
        // Clearing the interim hands the reference back to the assigned altitude.
        assert_eq!(run(&mut m, &[11_700], a, None), AltConform::Converging);
    }

    // REQ: OA-DSP-118
    #[test]
    fn unknown_altitude_keeps_the_state() {
        let mut m = AltConformMem::default();
        let a = Some(10_000);
        run(&mut m, &[10_000, 10_000, 11_000, 11_000], a, None);
        assert_eq!(
            altitude_conform(&mut m, None, a, None),
            AltConform::Deviation
        );
        let mut m = AltConformMem::default();
        run(&mut m, &[10_000, 10_000], a, None);
        assert_eq!(altitude_conform(&mut m, None, a, None), AltConform::Level);
        // Off the altitude for one update, then moving back toward it but still outside: departing,
        // and a missing altitude keeps that state.
        assert_eq!(run(&mut m, &[10_800], a, None), AltConform::Departing);
        assert_eq!(run(&mut m, &[10_500], a, None), AltConform::Departing);
        assert_eq!(
            altitude_conform(&mut m, None, a, None),
            AltConform::Departing
        );
    }

    // REQ: OA-DSP-118
    #[test]
    fn extreme_values_do_not_overflow() {
        let mut m = AltConformMem::default();
        let _ = run(
            &mut m,
            &[i32::MIN + 1, i32::MAX, i32::MAX],
            Some(i32::MAX),
            None,
        );
        let _ = run(
            &mut m,
            &[i32::MIN + 1, i32::MIN + 1],
            Some(i32::MAX),
            Some(i32::MIN),
        );
    }
}
