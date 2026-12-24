//! Altitude conformance (a level bust): one track's altitude against its assigned or interim
//! altitude. Pure and fixed-width: the caller keeps one [`AltConformMem`] per track and feeds it
//! each altitude update; nothing here allocates or reads a clock.
//!
//! The tolerance and the level rule are ICAO Doc 4444 (16th ed., amdt 12) 8.5.5. No public FAA ERAM
//! or STARS value exists, and EUROCONTROL SPEC-0142 3.1.3 leaves every value a parameter. The
//! raise hold is OpenATCA's own value (see [`ALT_CONFORM_RAISE_UPDATES`]).

use oa_field_codec::{CodecError, Dec, Enc};

/// How far from the reference altitude a track may be and still conform in RVSM airspace, feet:
/// ICAO Doc 4444 8.5.5.1.1 (reference from FL290 to FL410 inclusive).
pub const ALT_CONFORM_TOLERANCE_RVSM_FT: u32 = 200;

/// The same tolerance in other airspace, feet: ICAO Doc 4444 8.5.5.2.1.
pub const ALT_CONFORM_TOLERANCE_OTHER_FT: u32 = 300;

/// Lowest reference altitude of RVSM airspace, feet (FL290), included.
pub const RVSM_FLOOR_FT: i32 = 29_000;

/// Highest reference altitude of RVSM airspace, feet (FL410), included.
pub const RVSM_CEILING_FT: i32 = 41_000;

/// Updates within tolerance in a row before a track has reached its level: the "three display
/// updates, three sensor updates" half of ICAO Doc 4444 8.5.5.2.5.
pub const ALT_CONFORM_LEVEL_UPDATES: u8 = 3;

/// Seconds from the first in-tolerance update of the run to the latest before a track has reached
/// its level: the "15 seconds" half of ICAO Doc 4444 8.5.5.2.5. Both this and
/// [`ALT_CONFORM_LEVEL_UPDATES`] must hold ("whichever is the greater").
pub const ALT_CONFORM_LEVEL_HOLD_S: i64 = 15;

/// Consecutive updates outside tolerance, not moving toward the reference, before a level bust is
/// raised. OpenATCA's own value with no published source: chosen to warn early while ignoring one
/// stray update, to be measured for nuisance on real hours.
pub const ALT_CONFORM_RAISE_UPDATES: u8 = 2;

const NS_PER_S: i64 = 1_000_000_000;

/// The tolerance for a reference altitude, feet: 200 from FL290 to FL410 inclusive (29,000 to
/// 41,000 ft), 300 elsewhere.
pub fn alt_conform_tolerance_ft(reference_ft: i32) -> u32 {
    if (RVSM_FLOOR_FT..=RVSM_CEILING_FT).contains(&reference_ft) {
        ALT_CONFORM_TOLERANCE_RVSM_FT
    } else {
        ALT_CONFORM_TOLERANCE_OTHER_FT
    }
}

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

/// Per-track memory: 24 bytes, plain data, zero is the empty state.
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
    /// Time of the first update of the current within-tolerance run while not armed, ns.
    level_start_ns: i64,
    /// Consecutive within-tolerance updates while not armed.
    level_run: u8,
    /// Consecutive off-altitude, not-approaching updates while armed.
    off_run: u8,
}

/// Appends one track's memory (OA-REG-153).
pub fn alt_conform_mem_encode(mem: &AltConformMem, enc: &mut Enc) {
    let AltConformMem {
        reference_ft,
        last_alt_ft,
        has_reference,
        has_last,
        armed,
        alerted,
        level_start_ns,
        level_run,
        off_run,
    } = mem;
    enc.i32(*reference_ft);
    enc.i32(*last_alt_ft);
    enc.bool(*has_reference);
    enc.bool(*has_last);
    enc.bool(*armed);
    enc.bool(*alerted);
    enc.i64(*level_start_ns);
    enc.u8(*level_run);
    enc.u8(*off_run);
}

/// Reads the memory [`alt_conform_mem_encode`] wrote.
pub fn alt_conform_mem_decode(dec: &mut Dec<'_>) -> Result<AltConformMem, CodecError> {
    Ok(AltConformMem {
        reference_ft: dec.i32()?,
        last_alt_ft: dec.i32()?,
        has_reference: dec.bool()?,
        has_last: dec.bool()?,
        armed: dec.bool()?,
        alerted: dec.bool()?,
        level_start_ns: dec.i64()?,
        level_run: dec.u8()?,
        off_run: dec.u8()?,
    })
}

/// The reference altitude: the interim one when set, else the assigned one.
pub const fn reference_altitude(assigned: Option<i32>, interim: Option<i32>) -> Option<i32> {
    match interim {
        Some(_) => interim,
        None => assigned,
    }
}

/// Folds one update into `mem` and returns the state. `time_ns` is the update's own measurement
/// time (nanoseconds on any steady scale; the level rule uses only differences). `alt_ft` is the track altitude (`None` when
/// unknown: the memory and the last state are kept, so a dropout neither raises nor clears an
/// alert). A new reference altitude clears the memory and any alert.
pub fn altitude_conform(
    mem: &mut AltConformMem,
    time_ns: i64,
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
    if err <= alt_conform_tolerance_ft(reference) {
        mem.off_run = 0;
        mem.alerted = false;
        if !mem.armed {
            if mem.level_run == 0 {
                mem.level_start_ns = time_ns;
            }
            mem.level_run = mem.level_run.saturating_add(1);
            // An update stamped before the run's first counts as no time elapsed.
            let held_ns = time_ns.saturating_sub(mem.level_start_ns);
            mem.armed = mem.level_run >= ALT_CONFORM_LEVEL_UPDATES
                && held_ns >= ALT_CONFORM_LEVEL_HOLD_S.saturating_mul(NS_PER_S);
        }
    } else if mem.armed {
        if toward {
            mem.off_run = 0;
        } else {
            mem.off_run = mem.off_run.saturating_add(1);
            if mem.off_run >= ALT_CONFORM_RAISE_UPDATES {
                mem.alerted = true;
            }
        }
    } else {
        mem.level_run = 0;
        mem.level_start_ns = 0;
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
    } else if mem.last_alt_ft.abs_diff(mem.reference_ft)
        > alt_conform_tolerance_ft(mem.reference_ft)
    {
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

    const S: i64 = NS_PER_S;
    const MS: i64 = NS_PER_S / 1000;

    /// One track's memory with a clock the tests advance.
    #[derive(Default)]
    struct Rig {
        mem: AltConformMem,
        t_ns: i64,
    }

    impl Rig {
        /// Feeds each altitude 10 s after the one before.
        fn run(&mut self, alts: &[i32], a: Option<i32>, i: Option<i32>) -> AltConform {
            let mut last = AltConform::NoReference;
            for &alt in alts {
                self.t_ns += 10 * S;
                last = altitude_conform(&mut self.mem, self.t_ns, Some(alt), a, i);
            }
            last
        }

        /// Feeds one altitude `dt_ns` after the one before.
        fn step(&mut self, dt_ns: i64, alt: i32, a: i32) -> AltConform {
            self.t_ns += dt_ns;
            altitude_conform(&mut self.mem, self.t_ns, Some(alt), Some(a), None)
        }

        /// Arms the track at `a`: three updates on it, 10 s apart.
        fn armed(a: i32) -> Self {
            let mut rig = Rig::default();
            assert_eq!(rig.run(&[a, a], Some(a), None), AltConform::Converging);
            assert_eq!(rig.run(&[a], Some(a), None), AltConform::Level);
            rig
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn no_reference_is_never_judged() {
        let mut r = Rig::default();
        assert_eq!(
            r.run(&[10_000, 14_000], None, None),
            AltConform::NoReference
        );
        assert_eq!(r.mem, AltConformMem::default());
    }

    // REQ: OA-DSP-118
    #[test]
    fn level_then_leaving_alerts_after_the_hold() {
        let mut r = Rig::armed(10_000);
        let a = Some(10_000);
        assert_eq!(r.run(&[10_050], a, None), AltConform::Level);
        assert_eq!(r.run(&[10_400], a, None), AltConform::Departing);
        assert_eq!(r.run(&[10_600], a, None), AltConform::Deviation);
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
        let mut r = Rig::armed(10_000);
        let a = Some(10_000);
        assert_eq!(r.run(&[10_500], a, None), AltConform::Departing);
        assert_eq!(r.run(&[10_100], a, None), AltConform::Level);
        assert_eq!(r.run(&[10_500], a, None), AltConform::Departing);
    }

    // REQ: OA-DSP-118
    #[test]
    fn tolerance_by_reference_altitude() {
        assert_eq!(alt_conform_tolerance_ft(29_000), 200);
        assert_eq!(alt_conform_tolerance_ft(41_000), 200);
        assert_eq!(alt_conform_tolerance_ft(35_000), 200);
        assert_eq!(alt_conform_tolerance_ft(28_000), 300);
        assert_eq!(alt_conform_tolerance_ft(42_000), 300);
        assert_eq!(alt_conform_tolerance_ft(28_999), 300);
        assert_eq!(alt_conform_tolerance_ft(41_001), 300);
        assert_eq!(alt_conform_tolerance_ft(0), 300);
        assert_eq!(alt_conform_tolerance_ft(-1_000), 300);
        assert_eq!(alt_conform_tolerance_ft(i32::MIN), 300);
        assert_eq!(alt_conform_tolerance_ft(i32::MAX), 300);
    }

    // REQ: OA-DSP-118
    #[test]
    fn tolerance_edge_conforms_and_one_foot_more_does_not() {
        for (reference, tol) in [
            (29_000, 200),
            (41_000, 200),
            (28_000, 300),
            (42_000, 300),
            (28_999, 300),
            (41_001, 300),
            (10_000, 300),
        ] {
            for sign in [1, -1] {
                let edge = reference + sign * tol;
                let beyond = reference + sign * (tol + 1);
                // Armed on the edge, still level on it.
                let mut r = Rig::default();
                assert_eq!(
                    r.run(&[reference, edge, edge, edge], Some(reference), None),
                    AltConform::Level,
                    "{reference} {sign}"
                );
                // One foot beyond: not level (never armed), and once armed, off after the hold.
                let mut r = Rig::default();
                assert_eq!(
                    r.run(&[reference, beyond, beyond, beyond], Some(reference), None),
                    AltConform::Converging,
                    "{reference} {sign}"
                );
                let mut r = Rig::armed(reference);
                assert_eq!(
                    r.run(&[beyond], Some(reference), None),
                    AltConform::Departing
                );
                assert_eq!(
                    r.run(&[beyond], Some(reference), None),
                    AltConform::Deviation,
                    "{reference} {sign}"
                );
            }
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn raising_takes_two_updates_off_altitude_in_both_bands() {
        // Inside the RVSM band 200 ft is the edge; outside it 300 ft is.
        for (reference, off) in [(35_000, 200), (35_000, 201), (10_000, 300), (10_000, 301)] {
            let mut r = Rig::armed(reference);
            let a = Some(reference);
            let bust = off > alt_conform_tolerance_ft(reference) as i32;
            let first = r.run(&[reference + off], a, None);
            assert_eq!(
                first,
                if bust {
                    AltConform::Departing
                } else {
                    AltConform::Level
                },
                "{reference} {off}"
            );
            let second = r.run(&[reference + off], a, None);
            assert_eq!(
                second,
                if bust {
                    AltConform::Deviation
                } else {
                    AltConform::Level
                },
                "{reference} {off}"
            );
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn three_updates_in_exactly_15_s_arm() {
        let mut r = Rig::default();
        assert_eq!(r.step(0, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(7_500 * MS, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(7_500 * MS, 10_000, 10_000), AltConform::Level);
    }

    // REQ: OA-DSP-118
    #[test]
    fn three_updates_in_14_999_s_do_not_arm_and_the_fourth_at_15_s_does() {
        let mut r = Rig::default();
        assert_eq!(r.step(0, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(7_499 * MS, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(7_500 * MS, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.t_ns, 14_999 * MS);
        assert_eq!(r.step(MS, 10_000, 10_000), AltConform::Level);
    }

    // REQ: OA-DSP-118
    #[test]
    fn two_updates_over_30_s_do_not_arm_and_the_third_does() {
        let mut r = Rig::default();
        assert_eq!(r.step(0, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(30 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_000, 10_000), AltConform::Level);
    }

    // REQ: OA-DSP-118
    #[test]
    fn an_update_outside_tolerance_restarts_the_count_and_the_15_s() {
        // Restarts the 15 s: the run begins at 16 s, so three updates by 18 s are not 15 s.
        let mut r = Rig::default();
        assert_eq!(r.step(0, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(8 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_500, 10_000), AltConform::Converging);
        assert_eq!(r.step(7 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(12 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_000, 10_000), AltConform::Level);
        // Restarts the count: 15 s pass with one update before the break and one after it, then a
        // run of two; only the third of the new run arms.
        let mut r = Rig::default();
        assert_eq!(r.step(0, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(5 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_500, 10_000), AltConform::Converging);
        assert_eq!(r.step(14 * S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(S, 10_000, 10_000), AltConform::Converging);
        assert_eq!(r.step(14 * S, 10_000, 10_000), AltConform::Level);
    }

    // REQ: OA-DSP-118
    #[test]
    fn a_stamp_before_the_runs_first_counts_as_no_time() {
        let mut r = Rig::default();
        r.step(0, 10_000, 10_000);
        r.step(S, 10_000, 10_000);
        assert_eq!(r.step(-100 * S, 10_000, 10_000), AltConform::Converging);
    }

    // REQ: OA-DSP-118
    #[test]
    fn alert_clears_on_return_and_on_new_assignment() {
        let mut r = Rig::armed(10_000);
        let a = Some(10_000);
        r.run(&[10_800, 11_000], a, None);
        // Moving back toward it keeps the alert until within tolerance.
        assert_eq!(r.run(&[10_600], a, None), AltConform::Deviation);
        assert_eq!(r.run(&[10_200], a, None), AltConform::Level);
        // Alert again, then a new assignment clears it.
        assert_eq!(r.run(&[11_000, 11_100], a, None), AltConform::Deviation);
        assert_eq!(r.run(&[11_100], Some(12_000), None), AltConform::Converging);
    }

    // REQ: OA-DSP-118
    #[test]
    fn climb_to_a_new_altitude_is_not_alerted() {
        let mut r = Rig::armed(10_000);
        let a = Some(14_000);
        for alt in [10_500, 11_000, 12_000, 13_000, 13_500] {
            assert!(!altitude_conform(&mut r.mem, r.t_ns + 10 * S, Some(alt), a, None).is_alert());
            r.t_ns += 10 * S;
        }
        assert_eq!(r.run(&[13_900, 14_000, 14_000], a, None), AltConform::Level);
        // After arrival, leaving it alerts.
        assert_eq!(r.run(&[14_700, 14_900], a, None), AltConform::Deviation);
    }

    // REQ: OA-DSP-118
    #[test]
    fn stalled_short_of_a_new_altitude_never_armed_never_alerts() {
        let mut r = Rig::armed(10_000);
        for _ in 0..20 {
            assert_eq!(r.run(&[11_000], Some(14_000), None), AltConform::Converging);
        }
    }

    // REQ: OA-DSP-118
    #[test]
    fn interim_altitude_is_the_reference_when_set() {
        let (a, i) = (Some(14_000), Some(11_000));
        assert_eq!(reference_altitude(a, i), i);
        assert_eq!(reference_altitude(a, None), a);
        let mut r = Rig::default();
        // Level at the interim but 3000 ft under the assigned: conforming.
        assert_eq!(r.run(&[11_000, 11_000, 11_000], a, i), AltConform::Level);
        assert_eq!(r.run(&[11_600, 11_700], a, i), AltConform::Deviation);
        // Clearing the interim hands the reference back to the assigned altitude.
        assert_eq!(r.run(&[11_700], a, None), AltConform::Converging);
    }

    // REQ: OA-DSP-118
    #[test]
    fn unknown_altitude_keeps_the_state() {
        let a = Some(10_000);
        let mut r = Rig::armed(10_000);
        r.run(&[11_000, 11_000], a, None);
        assert_eq!(
            altitude_conform(&mut r.mem, r.t_ns, None, a, None),
            AltConform::Deviation
        );
        let mut r = Rig::armed(10_000);
        assert_eq!(
            altitude_conform(&mut r.mem, r.t_ns, None, a, None),
            AltConform::Level
        );
        // Off the altitude for one update, then moving back toward it but still outside: departing,
        // and a missing altitude keeps that state.
        assert_eq!(r.run(&[10_800], a, None), AltConform::Departing);
        assert_eq!(r.run(&[10_500], a, None), AltConform::Departing);
        assert_eq!(
            altitude_conform(&mut r.mem, r.t_ns, None, a, None),
            AltConform::Departing
        );
    }

    // REQ: OA-DSP-118
    #[test]
    fn extreme_values_do_not_overflow() {
        let mut r = Rig::default();
        let _ = r.run(&[i32::MIN + 1, i32::MAX, i32::MAX], Some(i32::MAX), None);
        let _ = r.run(
            &[i32::MIN + 1, i32::MIN + 1],
            Some(i32::MAX),
            Some(i32::MIN),
        );
        let mut mem = AltConformMem::default();
        for t in [i64::MIN, i64::MAX, 0, i64::MAX] {
            let _ = altitude_conform(&mut mem, t, Some(10_000), Some(10_000), None);
        }
    }
}
