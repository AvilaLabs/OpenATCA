//! The flight plans of a whole-NAS run (OA-REG-097, row w2-51). Shell (B1, B3).
//!
//! `regional-scale-load --whole-nas --clip FILE --sfdps FILE` streams recorded SFDPS beside the
//! clip (OA-RPL-002). Only the flights of the run's own centre are kept and they are given its
//! code, as the plain clip run does. The runtime joins a track to a flight on the positive full
//! aircraft address (OA-REG-002) and keeps every claimant; nothing here adds a join by callsign.
//!
//! This module counts what the feed carried, so that a run that joins nothing is seen: the plans
//! read (distinct flights with at least one kept event), the plans that carry a Mode S address
//! (the only ones that can join), the plans whose address a track of the feed also carries, the
//! tracks (aircraft with a position report) no plan names, and the plans no track names. The
//! tracks are the aircraft the feed reported, not the ones the tracker confirmed; the count is of
//! the join key, not of the tracker's table. Counting reads the events as they go to the runtime
//! and changes none of them. Wall time is not read here (RULESET B6).

use crate::input::{EventKind, FlightOperation, NormalizedEvent, SourceKind};
use std::collections::{BTreeMap, BTreeSet};

/// What the feed carried, while it is read. A7.2: cold struct.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanTally {
    /// Each plan (flight GUFI) and the Mode S addresses its events named.
    plans: BTreeMap<u128, BTreeSet<u32>>,
    /// The addresses of the aircraft with a position report.
    tracks: BTreeSet<u32>,
    flight_events: u64,
    events_without_gufi: u64,
    handoff_events: u64,
    route_events: u64,
    /// The plans a filed route text was read for.
    route_gufis: BTreeSet<u128>,
}

/// The counts of a run's plans. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanCounts {
    pub plans_read: u64,
    /// Plans that carry a Mode S address: the most that can join.
    pub plans_with_address: u64,
    /// Plans with an address a track of the feed carries too.
    pub plans_joined: u64,
    /// Plans with no track: no address, or none that a track carries.
    pub plans_without_track: u64,
    /// Aircraft with a position report in the feed.
    pub tracks: u64,
    /// Of them, those no plan names.
    pub tracks_without_plan: u64,
    pub flight_events: u64,
    /// Flight events with no GUFI (a plan keyed by its flight key): counted, not tallied by plan.
    pub events_without_gufi: u64,
    pub handoff_events: u64,
    pub route_events: u64,
    /// Plans a filed route text was read for, and of them those joined to a track.
    pub route_plans: u64,
    pub route_plans_joined: u64,
}

impl PlanTally {
    /// Reads one event of the feed.
    pub fn note(&mut self, event: &NormalizedEvent) {
        match (event.source, &event.kind) {
            (SourceKind::Surveillance, EventKind::Position { .. }) => {
                if event.identity.aircraft_address > 0 {
                    self.tracks.insert(event.identity.aircraft_address);
                }
            }
            // A filed route text is its own item, of the Route source, keyed by the GUFI.
            (SourceKind::Route, EventKind::FiledRoute { .. }) => {
                self.route_events = self.route_events.saturating_add(1);
                self.route_gufis.insert(event.identity.flight_gufi);
            }
            (SourceKind::Flight, EventKind::FeedState { .. }) => {}
            (SourceKind::Flight, kind) => {
                self.flight_events = self.flight_events.saturating_add(1);
                match kind {
                    EventKind::Flight(FlightOperation::Handoff { .. })
                    | EventKind::Flight(FlightOperation::HandoffByKey { .. }) => {
                        self.handoff_events = self.handoff_events.saturating_add(1);
                    }
                    EventKind::Route { .. } | EventKind::FiledRoute { .. } => {
                        self.route_events = self.route_events.saturating_add(1);
                    }
                    _ => {}
                }
                if event.identity.flight_gufi == 0 {
                    self.events_without_gufi = self.events_without_gufi.saturating_add(1);
                    return;
                }
                let addresses = self.plans.entry(event.identity.flight_gufi).or_default();
                if matches!(kind, EventKind::Flight(FlightOperation::SetAddress))
                    && event.identity.aircraft_address > 0
                {
                    addresses.insert(event.identity.aircraft_address);
                }
            }
            _ => {}
        }
    }

    /// The counts of everything read.
    pub fn counts(&self) -> PlanCounts {
        let named: BTreeSet<u32> = self.plans.values().flatten().copied().collect();
        let with_address = self.plans.values().filter(|a| !a.is_empty()).count();
        let joined = self
            .plans
            .values()
            .filter(|a| a.iter().any(|x| self.tracks.contains(x)))
            .count();
        let tracks_without_plan = self.tracks.iter().filter(|x| !named.contains(x)).count();
        let n = |x: usize| u64::try_from(x).unwrap_or(u64::MAX);
        PlanCounts {
            plans_read: n(self.plans.len()),
            plans_with_address: n(with_address),
            plans_joined: n(joined),
            plans_without_track: n(self.plans.len() - joined),
            tracks: n(self.tracks.len()),
            tracks_without_plan: n(tracks_without_plan),
            flight_events: self.flight_events,
            events_without_gufi: self.events_without_gufi,
            handoff_events: self.handoff_events,
            route_events: self.route_events,
            route_plans: n(self.route_gufis.len()),
            route_plans_joined: n(self
                .route_gufis
                .iter()
                .filter(|gufi| {
                    self.plans
                        .get(gufi)
                        .is_some_and(|a| a.iter().any(|x| self.tracks.contains(x)))
                })
                .count()),
        }
    }
}

/// The report's lines for the plans of a run.
/// What became of the NAS route texts of a run and what the route conformance decided on the
/// routes they made (OA-FLT-073, OA-REG-097).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteTextReport {
    pub counts: oa_regional_session::nas_route_stage::NasRouteCounts,
    pub conform: oa_regional_session::route_conform::ConformTotals,
    /// The distinct flights counted at each gate of the association and of the probe.
    pub association: Option<oa_regional_session::probe_cycle::ProbeTally>,
}

/// The report lines of the route texts: the outcomes, the level each was resolved at, the texts
/// with no flight, and the conformance decisions by kind.
pub fn route_text_lines(r: &RouteTextReport) -> String {
    let c = &r.counts;
    let mut out = format!(
        "NAS route texts (agreed/route@nasRouteText, OA-FLT-073): put to the resolver {}, resolved {}, refused {}\n\
         \x20 level: requested altitude {}, assigned altitude {}, neither {}\n\
         \x20 quarantined: no flight for the GUFI {}, flight with no aircraft address {}\n",
        c.texts,
        c.resolved,
        c.refused.values().sum::<u64>(),
        c.level_requested,
        c.level_assigned,
        c.level_neither,
        c.route_for_unknown_flight,
        c.route_for_flight_without_key,
    );
    for (name, count) in &c.refused {
        out.push_str(&format!("\x20 refused: {name} {count}\n"));
    }
    if let Some(a) = &r.association {
        out.push_str(&format!(
            "association of a track to its flight (distinct flights by Mode S address, OA-REG-002): one plan claimant {}, matched on callsign and centre {}, with a flight message fresh within the drop time {}, corroborated (active or departed plan) {}\n\
             \x20 conflict probe (distinct flights): active {}, holding a route {}, with a cursor from the source {}, with a cursor derived from the track {}, probed {}\n",
            a.claimed.len(),
            a.matched.len(),
            a.fresh.len(),
            a.corroborated.len(),
            a.active.len(),
            a.with_route.len(),
            a.source_cursor.len(),
            a.derived_cursor.len(),
            a.probed.len(),
        ));
    }
    let t = &r.conform;
    out.push_str(&format!(
        "route conformance by kind: judged against a route {} (no alert {}, off route {}), alerts raised {}, ended cleared {}, ended route changed {}\n",
        t.judged_no_alert.saturating_add(t.judged_off_route),
        t.judged_no_alert,
        t.judged_off_route,
        t.raised,
        t.ended_cleared,
        t.ended_route_changed,
    ));
    out.push_str(&format!(
        "route conformance not judged, by reason: no route {}, one point {}, doubtful {}, position unknown {}, r95 unknown {}, before first point {}, past last point {}, time backwards {}, duplicate time {}, gap too long {}, geometry {}\n",
        t.not_judged[0], t.not_judged[1], t.not_judged[2], t.not_judged[3], t.not_judged[4],
        t.not_judged[5], t.not_judged[6], t.not_judged[7], t.not_judged[8], t.not_judged[9],
        t.not_judged[10],
    ));
    out
}

pub fn plan_lines(p: &PlanCounts) -> String {
    format!(
        "flight plans (SFDPS, the run's own centre; joined to a track on the full Mode S address, OA-REG-002):\n\
         \x20 plans read {}, with a Mode S address {}, joined to a track {}, with no track {}\n\
         \x20 tracks (aircraft with a position report) {}, with no plan {}\n\
         \x20 flight events {} (route {}, handoff {}, with no GUFI {})\n\
         \x20 plans with a route text {}, of them joined to a track {}\n",
        p.plans_read,
        p.plans_with_address,
        p.plans_joined,
        p.plans_without_track,
        p.tracks,
        p.tracks_without_plan,
        p.flight_events,
        p.route_events,
        p.handoff_events,
        p.events_without_gufi,
        p.route_plans,
        p.route_plans_joined
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{parse_event_line, Identity};

    #[allow(clippy::expect_used)]
    fn track(address: &str) -> NormalizedEvent {
        parse_event_line(&format!(
            "v1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\t{address}\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0"
        ))
        .expect("a position row")
    }

    fn flight(gufi: u128, address: u32, kind: EventKind) -> NormalizedEvent {
        let mut event = track("ABCDEF");
        event.source = SourceKind::Flight;
        event.identity = Identity {
            flight_gufi: gufi,
            aircraft_address: address,
        };
        event.kind = kind;
        event
    }

    // Derivation: five plans. Plan 1 names address 0xA1 and a track carries it, so it is joined.
    // Plan 2 names 0xA2 and no track carries it. Plan 3 names none. Plan 4 names 0xA1 too (two
    // claimants of one track: both are joined, none is chosen). Plan 5 has only a handoff and a
    // route. The tracks are 0xA1 and 0x0B3 (no plan names it): two tracks, one with no plan. So:
    // read 5, with an address 3, joined 2, with no track 3, tracks 2, tracks with no plan 1.
    // A feed-state row is no flight, and an event with no GUFI is counted apart.
    // REQ: OA-REG-097
    #[test]
    fn the_plans_are_counted_by_the_address_join_and_a_plan_with_no_address_joins_nothing() {
        let mut tally = PlanTally::default();
        tally.note(&track("0000A1"));
        tally.note(&track("0000A1"));
        tally.note(&track("0000B3"));
        let set = EventKind::Flight(FlightOperation::SetAddress);
        tally.note(&flight(1, 0xA1, set));
        tally.note(&flight(2, 0xA2, set));
        tally.note(&flight(3, 0, EventKind::Flight(FlightOperation::Depart)));
        tally.note(&flight(4, 0xA1, set));
        tally.note(&flight(
            5,
            0,
            EventKind::Flight(FlightOperation::Handoff {
                operation: crate::input::HandoffOperation::Offer,
                unit: [0; 8],
            }),
        ));
        tally.note(&flight(0, 0, EventKind::Flight(FlightOperation::Depart)));
        let c = tally.counts();
        assert_eq!(
            (
                c.plans_read,
                c.plans_with_address,
                c.plans_joined,
                c.plans_without_track
            ),
            (5, 3, 2, 3)
        );
        assert_eq!((c.tracks, c.tracks_without_plan), (2, 1));
        assert_eq!(
            (c.flight_events, c.handoff_events, c.events_without_gufi),
            (6, 1, 1)
        );
        let text = plan_lines(&c);
        assert!(text.contains(
            "plans read 5, with a Mode S address 3, joined to a track 2, with no track 3"
        ));
        assert!(text.contains("tracks (aircraft with a position report) 2, with no plan 1"));
    }

    // Derivation: a feed with no SFDPS has no plans and every track is without one; the counts
    // are zero, not missing.
    // REQ: OA-REG-097
    #[test]
    fn a_feed_with_no_plans_has_every_track_without_one() {
        let mut tally = PlanTally::default();
        tally.note(&track("0000A1"));
        let c = tally.counts();
        assert_eq!(
            (c.plans_read, c.plans_joined, c.plans_without_track),
            (0, 0, 0)
        );
        assert_eq!((c.tracks, c.tracks_without_plan), (1, 1));
    }
}
