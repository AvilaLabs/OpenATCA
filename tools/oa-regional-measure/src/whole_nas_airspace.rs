//! The airspace alerts of the conflict probe over a whole-NAS run, by status, volume and flight
//! (OA-REG-073). Shell (B1, B3, B7).
//!
//! The probe lists an alert for every flight whose predicted path enters a volume, at every cycle
//! it does so: a flight that stays on one path toward one volume has an alert at each of the
//! cycles until it enters or leaves. The tally tells those repeats from distinct flight and
//! volume pairs, names the volumes and flights with the most, and counts the volumes by schedule,
//! because a volume whose schedule is unknown is probed as if active and its alerts are marked
//! `ScheduleUnknown` rather than predicted. Measured only; no decision reads it (RULESET B6).

use oa_regional_session::probe_cycle::{AlertStatus, ProbeCycle, ProbeTarget};
use std::collections::BTreeMap;

/// How many volumes and flights are named, most alerts first.
pub const TOP: usize = 10;
/// The most distinct flight and volume pairs held; past it a pair is counted, not remembered.
const MAX_PAIRS: usize = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AirspaceAlerts {
    /// Alerts by their status: a predicted entry, an entry into a volume of unknown schedule, and
    /// a query the airspace check could not decide.
    pub predicted: u64,
    pub schedule_unknown: u64,
    pub unresolved: u64,
    /// The volumes of the session's model, and the most of them listed active, listed inactive and
    /// of unknown schedule at any cycle.
    pub volumes: u32,
    pub active: u32,
    pub inactive: u32,
    pub unknown: u32,
    /// Alerts by volume (the volume's place in the table and its designation) and by flight (its
    /// Mode S address).
    by_volume: BTreeMap<u16, (String, u64)>,
    by_flight: BTreeMap<u32, u64>,
    /// Each distinct flight and volume pair with the last probe cycle (counted from 1) that had
    /// an alert for it.
    pairs: BTreeMap<(u32, u16), u64>,
    /// Probe cycles seen, and the episodes: runs of consecutive cycles with an alert for one pair.
    pub cycles: u64,
    pub episodes: u64,
    /// The unresolved alerts by the refusal the airspace check gave.
    refusals: BTreeMap<String, u64>,
    /// Pairs not remembered because the table was full.
    pub pairs_over_cap: u64,
    /// The volumes with a limit above the ground, and how many of them have terrain under them
    /// (the rest are probed with an unknown altitude).
    pub above_ground: u64,
    pub with_terrain: u64,
}

impl AirspaceAlerts {
    /// Counts the volumes with a limit above the ground from the session's notes on them
    /// (`regional_sua_altitude_notes`): the ones that name a terrain span have terrain.
    pub fn note_limits(&mut self, notes: &[(String, String)]) {
        self.above_ground = notes.len() as u64;
        self.with_terrain = notes
            .iter()
            .filter(|(_, note)| note.contains("terrain under the volume spans"))
            .count() as u64;
    }

    /// Counts the airspace alerts of one probe cycle.
    pub fn note(&mut self, cycle: &ProbeCycle) {
        self.note_with_pair_limit(cycle, MAX_PAIRS);
    }

    /// [`Self::note`] remembering at most `pair_limit` distinct pairs.
    fn note_with_pair_limit(&mut self, cycle: &ProbeCycle, pair_limit: usize) {
        self.cycles += 1;
        self.volumes = self.volumes.max(cycle.sua_volumes);
        self.active = self.active.max(cycle.sua_active);
        self.inactive = self.inactive.max(cycle.sua_inactive);
        let listed = cycle.sua_active.saturating_add(cycle.sua_inactive);
        self.unknown = self.unknown.max(cycle.sua_volumes.saturating_sub(listed));
        for row in &cycle.aircraft {
            for alert in &row.alerts {
                let ProbeTarget::Airspace { index, designation } = &alert.target else {
                    continue;
                };
                match alert.status {
                    AlertStatus::Predicted => self.predicted += 1,
                    AlertStatus::ScheduleUnknown => self.schedule_unknown += 1,
                    AlertStatus::Unresolved(refusal) => {
                        self.unresolved += 1;
                        *self.refusals.entry(format!("{refusal:?}")).or_insert(0) += 1;
                    }
                    AlertStatus::NotEvaluated | AlertStatus::AlertOpen => continue,
                }
                let entry = self
                    .by_volume
                    .entry(*index)
                    .or_insert_with(|| (designation.clone(), 0));
                entry.1 += 1;
                *self.by_flight.entry(row.key.aircraft_address).or_insert(0) += 1;
                let pair = (row.key.aircraft_address, *index);
                if self.pairs.len() < pair_limit || self.pairs.contains_key(&pair) {
                    let last = self.pairs.insert(pair, self.cycles);
                    if last.is_none_or(|last| last + 1 < self.cycles) {
                        self.episodes += 1;
                    }
                } else {
                    self.pairs_over_cap += 1;
                }
            }
        }
    }

    /// Every airspace alert counted.
    pub fn total(&self) -> u64 {
        self.predicted + self.schedule_unknown + self.unresolved
    }

    /// The report lines: the counts by status and schedule, the repeats, and the top volumes and
    /// flights. Empty when no airspace alert was counted and no volume was loaded.
    pub fn lines(&self) -> String {
        if self.total() == 0 && self.volumes == 0 {
            return String::new();
        }
        let pairs = self.pairs.len() as u64;
        let each = if pairs == 0 {
            0.0
        } else {
            self.total() as f64 / pairs as f64
        };
        let mut out = format!(
            "airspace alerts of the conflict probe (one per flight and volume at each of {} probe cycles the path enters the volume): predicted {}, schedule unknown {}, unresolved {}; {} distinct flight and volume pairs, {:.1} alerts each, {} episodes (runs of consecutive cycles with an alert for one pair){}\n",
            self.cycles,
            self.predicted,
            self.schedule_unknown,
            self.unresolved,
            pairs,
            each,
            self.episodes,
            if self.pairs_over_cap > 0 {
                format!(" (the table was full: {} more not remembered)", self.pairs_over_cap)
            } else {
                String::new()
            }
        );
        out.push_str(&format!(
            "  volumes of the snapshot {}: most listed active at a cycle {}, inactive {}, schedule unknown {} (a volume of unknown schedule is probed as active and its alerts are marked schedule unknown)\n",
            self.volumes, self.active, self.inactive, self.unknown
        ));
        if self.above_ground > 0 {
            out.push_str(&format!(
                "  volumes with a limit above the ground {}, terrain under {} of them (the others are probed with an unknown altitude)\n",
                self.above_ground, self.with_terrain
            ));
        }
        if !self.refusals.is_empty() {
            let mut reasons: Vec<(&String, &u64)> = self.refusals.iter().collect();
            reasons.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            out.push_str("  unresolved alerts by the refusal of the airspace check:");
            for (reason, alerts) in reasons {
                out.push_str(&format!(" {reason} {alerts};"));
            }
            out.push('\n');
        }
        let mut volumes: Vec<(&u16, &(String, u64))> = self.by_volume.iter().collect();
        volumes.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(b.0)));
        out.push_str(&format!("  top {TOP} volumes by alerts:"));
        for (index, (designation, alerts)) in volumes.into_iter().take(TOP) {
            out.push_str(&format!(" {designation} (#{index}) {alerts};"));
        }
        out.push('\n');
        let mut flights: Vec<(&u32, &u64)> = self.by_flight.iter().collect();
        flights.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        out.push_str(&format!("  top {TOP} flights by alerts (Mode S address):"));
        for (address, alerts) in flights.into_iter().take(TOP) {
            out.push_str(&format!(" {address:06X} {alerts};"));
        }
        out.push('\n');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oa_airspace::core::conflict_probe::SuaRefusal;
    use oa_flight::trajectory::FlightKey;
    use oa_regional_session::probe_cycle::{
        NotProbedCounts, ProbeAircraft, ProbeAlert, ProbeState, SuaNotLoaded, SuaRefusalCounts,
    };

    fn key(address: u32) -> FlightKey {
        FlightKey {
            gufi: [0; 16],
            aircraft_address: address,
            centre: *b"ZJX1",
            plan_id: [0; 12],
        }
    }

    fn alert(index: u16, designation: &str, status: AlertStatus) -> ProbeAlert {
        ProbeAlert {
            target: ProbeTarget::Airspace {
                index,
                designation: designation.to_string(),
            },
            status,
            time_to_loss_ms: Some(1_000),
            min_horizontal_m: None,
            min_vertical_ft: None,
        }
    }

    fn cycle(rows: Vec<(u32, Vec<ProbeAlert>)>) -> ProbeCycle {
        ProbeCycle {
            frame_sequence: 0,
            state_ms: 0,
            development_horizontal_m: 9_260.0,
            development_vertical_ft: 1_000.0,
            active_flights: 0,
            probed_flights: 0,
            not_probed: NotProbedCounts::default(),
            pairs_probed: 0,
            pairs_refused: 0,
            pairs_deferred: 0,
            work_charged: 0,
            state: ProbeState::Complete,
            pairs_prefiltered: 0,
            pairs_prefiltered_by_segments: 0,
            on_ground: 0,
            flights_off_grid: 0,
            sua_volumes: 10,
            sua_inactive: 2,
            sua_prefiltered: 0,
            sua_refused: SuaRefusalCounts::default(),
            sua_not_loaded: SuaNotLoaded::default(),
            sua_active: 3,
            sua_overrides: 0,
            aircraft: rows
                .into_iter()
                .map(|(address, alerts)| ProbeAircraft {
                    key: key(address),
                    not_probed: None,
                    alerts,
                })
                .collect(),
        }
    }

    // Derivation: two flights and three volumes over two cycles. Flight 0xA1 has an alert against
    // R-1 at both cycles (one pair, two alerts) and one against R-2 of unknown schedule; 0xB2 has
    // one against R-1 and an unresolved one against R-3. The counts: predicted 3, schedule
    // unknown 1, unresolved 1, five alerts; the distinct pairs (0xA1, R-1), (0xA1, R-2), (0xB2,
    // R-1), (0xB2, R-3) are 4, so 1.2 alerts each; R-1 has 3, and 0xA1 has 3. A pair alert of
    // two aircraft is not an airspace alert and is not counted. Of the 10 volumes, 3 are active,
    // 2 inactive and 5 of unknown schedule. Episodes: the two consecutive cycles of (0xA1, R-1)
    // are one, so the four pairs are 4 episodes; the one unresolved alert is an
    // `UnsampledPossibleEntry` refusal.
    //
    // Kills mutation: a repeat in the next cycle counted as a new episode, a pair whose alert
    // came back after a cycle without it not counted as new (see the second test), a refusal
    // counted under the wrong name.
    // REQ: OA-REG-073
    #[test]
    fn airspace_alerts_are_counted_by_status_volume_and_flight_and_repeats_are_told_from_pairs() {
        let mut tally = AirspaceAlerts::default();
        let first = cycle(vec![
            (
                0xA1,
                vec![
                    alert(0, "R-1", AlertStatus::Predicted),
                    alert(1, "R-2", AlertStatus::ScheduleUnknown),
                ],
            ),
            (
                0xB2,
                vec![
                    alert(0, "R-1", AlertStatus::Predicted),
                    alert(
                        2,
                        "R-3",
                        AlertStatus::Unresolved(SuaRefusal::UnsampledPossibleEntry),
                    ),
                    ProbeAlert {
                        target: ProbeTarget::Aircraft(key(0xA1)),
                        status: AlertStatus::Predicted,
                        time_to_loss_ms: Some(1_000),
                        min_horizontal_m: Some(100.0),
                        min_vertical_ft: Some(0.0),
                    },
                ],
            ),
        ]);
        let second = cycle(vec![(0xA1, vec![alert(0, "R-1", AlertStatus::Predicted)])]);
        tally.note(&first);
        tally.note(&second);
        assert_eq!(
            (tally.predicted, tally.schedule_unknown, tally.unresolved),
            (3, 1, 1)
        );
        assert_eq!(tally.total(), 5);
        assert_eq!(tally.pairs.len(), 4);
        assert_eq!(
            (tally.volumes, tally.active, tally.inactive, tally.unknown),
            (10, 3, 2, 5)
        );
        let lines = tally.lines();
        assert!(lines.contains("predicted 3, schedule unknown 1, unresolved 1; 4 distinct flight and volume pairs, 1.2 alerts each, 4 episodes"), "{lines}");
        assert!(
            lines.contains("by the refusal of the airspace check: UnsampledPossibleEntry 1;"),
            "{lines}"
        );
        assert!(
            lines.contains("top 10 volumes by alerts: R-1 (#0) 3; R-2 (#1) 1; R-3 (#2) 1;"),
            "{lines}"
        );
        assert!(
            lines.contains("top 10 flights by alerts (Mode S address): 0000A1 3; 0000B2 2;"),
            "{lines}"
        );
        assert!(lines.contains("volumes of the snapshot 10: most listed active at a cycle 3, inactive 2, schedule unknown 5"), "{lines}");
    }

    // Derivation: of three volumes with a limit above the ground two have terrain under them
    // (their note names its span) and one has none; the report says 3 and 2, and says nothing for
    // a run with none.
    //
    // Kills mutation: the volumes with no terrain counted as having it, the count swapped.
    // REQ: OA-REG-073
    #[test]
    fn the_report_counts_the_volumes_with_a_limit_above_the_ground_and_the_terrain_under_them() {
        let mut tally = AirspaceAlerts::default();
        tally.note(&cycle(Vec::new()));
        assert!(!tally.lines().contains("limit above the ground"));
        tally.note_limits(&[
            (
                "R-1".to_string(),
                "AGL limit, terrain under the volume spans 1 to 2 ft".to_string(),
            ),
            (
                "R-2".to_string(),
                "AGL limit, no terrain loaded under the volume".to_string(),
            ),
            (
                "R-3".to_string(),
                "AGL limit, terrain under the volume spans 5 to 9 ft".to_string(),
            ),
        ]);
        assert_eq!((tally.above_ground, tally.with_terrain), (3, 2));
        assert!(
            tally
                .lines()
                .contains("volumes with a limit above the ground 3, terrain under 2 of them"),
            "{}",
            tally.lines()
        );
    }

    // Derivation: one pair with an alert at cycles 1, 2, 4 and 5 has two episodes (1 to 2, 4 to 5)
    // and four alerts. A cycle with no row (3) is a gap.
    //
    // Kills mutation: the gap of one cycle not starting a new episode (`<` made `<=` in the test
    // for a run), every alert counted as an episode.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_that_alerts_again_after_a_cycle_without_an_alert_starts_a_new_episode() {
        let mut tally = AirspaceAlerts::default();
        let with = cycle(vec![(0xA1, vec![alert(0, "R-1", AlertStatus::Predicted)])]);
        let without = cycle(vec![]);
        for cycle in [&with, &with, &without, &with, &with] {
            tally.note(cycle);
        }
        assert_eq!((tally.cycles, tally.total(), tally.episodes), (5, 4, 2));
        assert_eq!(tally.pairs.len(), 1);
    }

    // Derivation: with room for two pairs, the third distinct pair is not remembered and is
    // counted once, a repeat of a remembered pair is still an alert of that pair and starts no
    // episode, and the alerts and the volume and flight counts include the pair not remembered.
    // Flights 1, 2 and 3 each have an alert against R-1: 3 alerts, 2 pairs, 1 over the cap, 2
    // episodes; at the next cycle flight 1 again (an alert of a remembered pair) and flight 3
    // again (still not remembered): 5 alerts, 2 pairs, 2 over the cap, 2 episodes.
    //
    // Kills mutation: a table that holds one pair more than its limit (`<` made `<=`), the count
    // of pairs over the limit changed to a difference or a product.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_past_the_limit_is_counted_and_not_remembered() {
        let mut tally = AirspaceAlerts::default();
        let first = cycle(vec![
            (1, vec![alert(0, "R-1", AlertStatus::Predicted)]),
            (2, vec![alert(0, "R-1", AlertStatus::Predicted)]),
            (3, vec![alert(0, "R-1", AlertStatus::Predicted)]),
        ]);
        tally.note_with_pair_limit(&first, 2);
        assert_eq!(
            (
                tally.total(),
                tally.pairs.len(),
                tally.pairs_over_cap,
                tally.episodes
            ),
            (3, 2, 1, 2)
        );
        let second = cycle(vec![
            (1, vec![alert(0, "R-1", AlertStatus::Predicted)]),
            (3, vec![alert(0, "R-1", AlertStatus::Predicted)]),
        ]);
        tally.note_with_pair_limit(&second, 2);
        assert_eq!(
            (
                tally.total(),
                tally.pairs.len(),
                tally.pairs_over_cap,
                tally.episodes
            ),
            (5, 2, 2, 2)
        );
        assert!(tally
            .lines()
            .contains("(the table was full: 2 more not remembered)"));
    }

    // REQ: OA-REG-073
    #[test]
    fn nothing_is_printed_for_a_run_with_no_volume_and_no_alert() {
        assert_eq!(AirspaceAlerts::default().lines(), "");
    }
}
