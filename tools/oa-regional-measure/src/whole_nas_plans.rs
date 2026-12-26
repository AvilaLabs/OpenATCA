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
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::Discriminant;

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

/// The events a run's reading made, by what they are and whether the run kept them: what the
/// reader's cap of events counts, another centre's copy of a flight with it. A7.2: cold struct.
#[derive(Clone, Debug, Default)]
pub struct ReadTally(HashMap<ReadKind, (String, u64)>);

/// An event's kind, its flight operation when it is one, and whether the run keeps it.
type ReadKind = (
    Discriminant<EventKind>,
    Option<Discriminant<FlightOperation>>,
    bool,
);

impl ReadTally {
    /// Counts one event as read; `kept` is whether it goes on to the runtime.
    pub fn count(&mut self, event: &NormalizedEvent, kept: bool) {
        let operation = match &event.kind {
            EventKind::Flight(operation) => Some(operation),
            _ => None,
        };
        let key = (
            std::mem::discriminant(&event.kind),
            operation.map(std::mem::discriminant),
            kept,
        );
        let named = || {
            // The variant's name is what stands before its fields.
            let said =
                operation.map_or_else(|| format!("{:?}", event.kind), |o| format!("Flight {o:?}"));
            let name = said.split(['(', '{']).next().unwrap_or_default().trim();
            let kept = if kept { "kept" } else { "another centre's" };
            format!("{name}\t{kept}")
        };
        let of = self.0.entry(key).or_insert_with(|| (named(), 0));
        of.1 = of.1.saturating_add(1);
    }

    /// A line for each kind, in name order, and their sum.
    pub fn lines(&self) -> String {
        let of: BTreeMap<&str, u64> = self.0.values().map(|(k, n)| (k.as_str(), *n)).collect();
        let sum = of.values().fold(0u64, |a, n| a.saturating_add(*n));
        let mut out: String = of
            .iter()
            .map(|(kind, n)| format!("events read\t{kind}\t{n}\n"))
            .collect();
        out.push_str(&format!("events read\tall\tall\t{sum}\n"));
        out
    }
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
                    | EventKind::Flight(FlightOperation::HandoffFromFeed { .. })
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
    /// The converted routes held at the end of the run, and how many hold a segment after vectors.
    pub vector_routes: (u64, u64),
    /// The first alerts the route conformance raised, to diagnose them.
    pub raised: Vec<oa_regional_session::route_conform::RaisedNote>,
    /// The distinct flights counted at each gate of the association and of the probe.
    pub association: Option<oa_regional_session::probe_cycle::ProbeTally>,
    /// The route texts put to the resolver by GUFI, kept only to diagnose a plan (empty otherwise).
    pub texts: std::collections::BTreeMap<u128, Vec<(i64, String)>>,
}

/// The report lines of the join of plans to tracks by address and by assigned beacon code
/// (OA-FLT-083): distinct plans over the run, the codes that joined nothing and why, the joins that
/// ended by cause, and the plans whose code alone would have picked another track than their
/// address, with the first of them listed.
fn join_lines(j: &oa_regional_session::plan_join::JoinTally) -> String {
    let mut out = format!(
        "beacon join (OA-FLT-083; distinct live plans of the run's own centre, a track joined by the Mode S address, by the assigned beacon code, or both): plans live {}, with an assigned code {}, joined by address {}, joined by code {}, joined by both {}\n\
         \x20 codes refused: ambiguous (two plans hold it or two tracks report it) {}, plans holding a non-discrete code {} (distinct codes {}), conflicts (a code join an address join refused) {}\n\
         \x20 code joins made {} (track-frames), ended: plan dropped {}, code changed {}, stale {}, track gone {}, other {}\n\
         \x20 plans with an address and a code {}: the code alone picks the track the address picks {}, another track (a wrong join) {}, no track at the address to compare {}\n",
        j.plans.len(),
        j.plans_with_code.len(),
        j.by_address.len(),
        j.by_code.len(),
        j.by_both.len(),
        j.ambiguous_codes.len(),
        j.refused_plans.len(),
        j.refused_codes.len(),
        j.conflicts.len(),
        j.code_joins_made,
        j.ended_plan_dropped,
        j.ended_code_changed,
        j.ended_stale,
        j.ended_track_gone,
        j.ended_other,
        j.plans_with_both.len(),
        j.both_agree.len(),
        j.both_disagree.len(),
        j.both_unverifiable.len(),
    );
    out.push_str(&confirm_lines(j));
    out.push_str(&wrong_aircraft_lines(j));
    for d in &j.disagreements {
        out.push_str(&format!(
            "\x20   wrong join: plan {:032x} address {:06X} code {:04o}: {}\n",
            d.gufi, d.address, d.code, d.reason
        ));
    }
    out
}

/// The plans the assigned code alone, and the code with the position check, put on an aircraft,
/// judged afterwards by the address the feed gave the plan (row w5-03: no flight data on a wrong
/// aircraft). The picks are the session's own (OA-FLT-083), made from the code and nothing of the
/// address, and so is the check (OA-FLT-084); only the sorting is done here. `wrong`: a track had
/// the plan's address and the code named another. `no track at the address`: the code named a track
/// of another address while none had the plan's, so it is not judged. `no address`: the feed gives
/// the plan none, so it cannot be judged; a pick that another plan's address refused is among these
/// for the code alone, and was not put to the check.
fn wrong_aircraft_lines(j: &oa_regional_session::plan_join::JoinTally) -> String {
    let c = &j.confirm;
    let wrong: BTreeSet<u128> = j.both_disagree.iter().map(|&(gufi, _)| gufi).collect();
    let confirmed_wrong: BTreeSet<u128> =
        c.disagree_confirmed.iter().map(|&(gufi, _)| gufi).collect();
    // Every plan with an address is in one of the three sets; what the code picked besides has none.
    let addressed = |gufi: &u128| {
        j.both_agree.contains(gufi) || j.both_unverifiable.contains(gufi) || wrong.contains(gufi)
    };
    let no_address: BTreeSet<u128> = j
        .by_code
        .iter()
        .copied()
        .chain(j.conflicts.iter().map(|&(gufi, _)| gufi))
        .filter(|gufi| !addressed(gufi))
        .collect();
    let unseen = |gufi: &&u128| !j.both_agree.contains(gufi) && !wrong.contains(gufi);
    let other = j.both_unverifiable.iter().filter(unseen).count();
    let confirmed_other = c
        .confirmed_plans
        .intersection(&j.both_unverifiable)
        .filter(|gufi| !c.agree_confirmed.contains(gufi))
        .count();
    let confirmed_no_address = c.confirmed_plans.iter().filter(|g| !addressed(g)).count();
    format!(
        "wrong aircraft, code alone (plans): right {}, wrong {}, both at some cutoff {}, no track at the address {other}, no address {}\n\
         wrong aircraft, code and position check (plans): right {}, wrong {}, both at some cutoff {}, no track at the address {confirmed_other}, no address {confirmed_no_address}\n\
         wrong aircraft, as the product runs (plans): joined by the address {}, drawn from a code join: other address {confirmed_other}, no address {confirmed_no_address}\n",
        j.both_agree.len(),
        wrong.len(),
        j.both_agree.intersection(&wrong).count(),
        no_address.len(),
        c.agree_confirmed.len(),
        confirmed_wrong.len(),
        c.agree_confirmed.intersection(&confirmed_wrong).count(),
        j.by_address.len(),
    )
}

/// The report lines of the position check of the code joins (OA-FLT-084): the plans confirmed and
/// not, the track-cutoffs by outcome, the confirmed joins that left, and the split of plans with an
/// address and a code into the code's agreeing picks and the picks the address refused, with the
/// lateral distance of each from the plan's resolved route.
fn confirm_lines(j: &oa_regional_session::plan_join::JoinTally) -> String {
    use oa_regional_session::plan_confirm::{Outcome, AIRPORT_M, CORRIDOR_M};
    let c = &j.confirm;
    let never = j.by_code.difference(&c.confirmed_plans).count();
    let agree_never = j.both_agree.difference(&c.agree_confirmed).count();
    let by_outcome = Outcome::ALL
        .iter()
        .zip(&c.by_outcome)
        .map(|(o, n)| format!("{}={n}", o.name()))
        .collect::<Vec<_>>()
        .join(", ");
    // The outcome each never-confirmed agreeing plan met most often.
    let mut why = [0usize; oa_regional_session::plan_confirm::OUTCOMES];
    for gufi in j.both_agree.difference(&c.agree_confirmed) {
        let most = c.plan_outcomes.get(gufi).and_then(|n| {
            n.iter()
                .enumerate()
                .rev()
                .max_by_key(|&(_, count)| *count)
                .map(|(at, _)| at)
        });
        if let Some(slot) = most.and_then(|at| why.get_mut(at)) {
            *slot += 1;
        }
    }
    let never_why = Outcome::ALL
        .iter()
        .zip(&why)
        .filter(|(_, n)| **n > 0)
        .map(|(o, n)| format!("{}={n}", o.name()))
        .collect::<Vec<_>>()
        .join(", ");
    let buckets = |counts: &[u64]| {
        counts
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "position check of the code joins (OA-FLT-084; corridor {:.1} NM of the resolved route, {:.1} NM of the departure or arrival airport with none, the level the plan states): plans joined by code {}, confirmed at some cutoff {}, never confirmed {}, not confirmed at some cutoff {}\n\
         \x20 code-join track-cutoffs by outcome: {}\n\
         \x20 confirmed joins that left (unconfirmed the next cutoff, join standing): {} times, {} plans\n\
         \x20 plans with an address and a code, the code's pick agreeing with the address: {}, of them confirmed at some cutoff {}, never confirmed {}; track-cutoffs confirmed {} of {}\n\
         \x20 the agreeing plans never confirmed, by the outcome each met most often: {}\n\
         \x20 picks the address refused (a wrong join, measured and never joined): {}, of them the check would have confirmed at some cutoff {}; track-cutoffs it would have confirmed {} of {}\n\
         \x20 distance from the resolved route, track-cutoffs in buckets (to 2, 5, 10, 20, 40, 80 NM, farther, no route): agreeing {}; refused {}\n",
        CORRIDOR_M / 1852.0,
        AIRPORT_M / 1852.0,
        j.by_code.len(),
        c.confirmed_plans.len(),
        never,
        c.unconfirmed_plans.len(),
        by_outcome,
        c.left,
        c.left_plans.len(),
        j.both_agree.len(),
        c.agree_confirmed.len(),
        agree_never,
        c.agree_frames[0],
        c.agree_frames[1],
        never_why,
        j.both_disagree.len(),
        c.disagree_confirmed.len(),
        c.disagree_frames[0],
        c.disagree_frames[1],
        buckets(&c.agree_buckets),
        buckets(&c.disagree_buckets),
    )
}

/// The agreeing plans that sat outside the corridor of their resolved route, 20 of them spread over
/// the list in GUFI order, each with the route texts filed for it (a diagnosis; only when texts
/// were kept).
fn far_lines(
    c: &oa_regional_session::plan_confirm::ConfirmTally,
    texts: &std::collections::BTreeMap<u128, Vec<(i64, String)>>,
) -> String {
    if texts.is_empty() {
        return String::new();
    }
    const FAR_M: u32 = 40 * 1852;
    let far: Vec<_> = c
        .far_plans
        .iter()
        .filter(|(_, p)| p.farthest.distance_m > FAR_M)
        .collect();
    let mut out = format!(
        "agreeing plans outside the corridor, farthest over 40 NM: {} (of {} outside it at some cutoff); 20 spread over them:\n",
        far.len(),
        c.far_plans.len()
    );
    let mut places = [0usize; 3];
    for (_, p) in &far {
        if let Some(n) = places.get_mut(usize::from(p.farthest.place)) {
            *n += 1;
        }
    }
    let [before, along, beyond] = places;
    out.push_str(&format!(
        "  where the nearest point of the route was at the farthest: before the first leg {}, along {}, beyond the last leg {}\n",
        before, along, beyond
    ));
    let step = (far.len() / 20).max(1);
    for (gufi, p) in far.iter().step_by(step).take(20) {
        let n = &p.farthest;
        let degrees = |v: i32| f64::from(v) / 1e7;
        out.push_str(&format!(
            "  gufi {gufi:032x} track {:06x}: {} track-cutoffs outside, {:.1} to {:.1} NM, nearest point {} (candidate {} of {} points), route {:016x} from ({:.3}, {:.3}) to ({:.3}, {:.3}), track ({:.3}, {:.3}) at {} ft\n",
            p.address,
            p.frames,
            f64::from(p.nearest_m) / 1852.0,
            f64::from(n.distance_m) / 1852.0,
            ["before the first leg", "along", "beyond the last leg"]
                .get(usize::from(n.place))
                .copied()
                .unwrap_or("?"),
            n.candidate,
            n.points,
            n.version,
            degrees(n.first.0),
            degrees(n.first.1),
            degrees(n.last.0),
            degrees(n.last.1),
            degrees(n.track.0),
            degrees(n.track.1),
            n.altitude_ft,
        ));
        for (at_ms, text) in texts.get(gufi).map(Vec::as_slice).unwrap_or(&[]) {
            out.push_str(&format!("    filed at {at_ms} ms: {text}\n"));
        }
    }
    out
}

/// The report lines of the liveness operations and of what the probe answered a flight with a
/// derived leg (OA-REG-002, OA-REG-073).
fn live_lines(a: &oa_regional_session::probe_cycle::ProbeTally) -> String {
    use oa_regional_session::probe_cycle::rank;
    let l = &a.live;
    let mut all = l.age_ms_all.clone();
    all.sort_unstable();
    let mut applied = l.age_ms_applied.clone();
    applied.sort_unstable();
    let by_reason = |m: &std::collections::BTreeMap<u8, u64>| {
        m.iter()
            .map(|(r, n)| {
                format!(
                    "{}={n}",
                    oa_flight::R_NAMES
                        .get(usize::from(*r))
                        .copied()
                        .unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let quarantined = l
        .quarantined
        .iter()
        .map(|(r, n)| format!("{r:#06x}={n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = format!(
        "liveness operations (OA-REG-002): reached the session {}, applied {} (renewing the lease {}, applied too old to renew {}), unchanged {}, refused by the table {} [{}], refused by the adapter {}, quarantined {} [{}]\n\
         \x20 receipt minus source time (s), every one reaching the table: p50 {:.1}, p95 {:.1}, max {:.1}; applied: p50 {:.1}, p95 {:.1}, max {:.1}\n",
        l.emitted,
        l.applied,
        l.renewing,
        l.too_old,
        l.unchanged,
        l.refused.values().sum::<u64>(),
        by_reason(&l.refused),
        l.adapter_refused,
        l.quarantined.values().sum::<u64>(),
        quarantined,
        rank(&all, 1, 2) as f64 / 1e3,
        rank(&all, 95, 100) as f64 / 1e3,
        all.last().copied().unwrap_or(0) as f64 / 1e3,
        rank(&applied, 1, 2) as f64 / 1e3,
        rank(&applied, 95, 100) as f64 / 1e3,
        applied.last().copied().unwrap_or(0) as f64 / 1e3,
    );
    let gufis: std::collections::BTreeSet<u128> = a.matched_gufi.values().copied().collect();
    let none_applied = gufis
        .iter()
        .filter(|g| l.flights.get(g).is_none_or(|f| f.applied == 0))
        .count();
    let none_renewed = gufis
        .iter()
        .filter(|g| l.flights.get(g).is_none_or(|f| f.renewals == 0))
        .count();
    let mut gaps: Vec<i64> = gufis
        .iter()
        .filter_map(|g| l.flights.get(g))
        .filter(|f| f.renewals > 1)
        .map(|f| f.max_renewal_gap_ms)
        .collect();
    gaps.sort_unstable();
    let mut applied_gaps: Vec<i64> = gufis
        .iter()
        .filter_map(|g| l.flights.get(g))
        .filter(|f| f.applied > 1)
        .map(|f| f.max_applied_gap_ms)
        .collect();
    applied_gaps.sort_unstable();
    out.push_str(&format!(
        "  matched flights {} (distinct GUFIs {}): with no applied liveness {}, with no lease renewal {}; longest gap between applied receipts per flight (s): p50 {:.1}, p95 {:.1}, max {:.1}; between renewing receipts: p50 {:.1}, p95 {:.1}, max {:.1}\n",
        a.matched.len(),
        gufis.len(),
        none_applied,
        none_renewed,
        rank(&applied_gaps, 1, 2) as f64 / 1e3,
        rank(&applied_gaps, 95, 100) as f64 / 1e3,
        applied_gaps.last().copied().unwrap_or(0) as f64 / 1e3,
        rank(&gaps, 1, 2) as f64 / 1e3,
        rank(&gaps, 95, 100) as f64 / 1e3,
        gaps.last().copied().unwrap_or(0) as f64 / 1e3,
    ));
    let mut by_answer: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
    for (_, answer) in &a.derived_answers {
        *by_answer.entry(answer.as_str()).or_default() += 1;
    }
    out.push_str(&format!(
        "  flights with a derived leg {}, answered at the first horizon (flight, answer pairs over all cycles): {:?}\n",
        a.derived_cursor.len(),
        by_answer
    ));
    out
}

/// The report lines of why the conflict probe took each active flight or left it out: the
/// outcome of every flight at every cycle, the outcome each flight had most often, the refusal
/// kinds over the horizons, and the age of the track the probe read against its limit.
fn probe_reason_lines(a: &oa_regional_session::probe_cycle::ProbeTally) -> String {
    use oa_regional_session::probe_cycle::{OWNER_STATES, TRACK_AGE_EDGES_MS};
    use std::collections::BTreeMap;
    let mut cycles: BTreeMap<&str, u64> = BTreeMap::new();
    let mut dominant: BTreeMap<&str, u32> = BTreeMap::new();
    for by_outcome in a.outcomes.values() {
        for (outcome, count) in by_outcome {
            *cycles.entry(outcome.as_str()).or_default() += u64::from(*count);
        }
        // Most cycles wins; a tie goes to the name that sorts first, so the line is stable.
        if let Some((outcome, _)) = by_outcome
            .iter()
            .max_by(|x, y| x.1.cmp(y.1).then_with(|| y.0.cmp(x.0)))
        {
            *dominant.entry(outcome.as_str()).or_default() += 1;
        }
    }
    let mut out = format!(
        "  conflict probe, flight-cycles left out by the cycle's own counts: no route resolved {}, no trajectory {}, over capacity {}, no position radius {}\n\
         \x20 conflict probe, outcome of each flight at each cycle (flight-cycles): {cycles:?}\n\
         \x20 conflict probe, outcome each flight had most often (flights): {dominant:?}\n\
         \x20 conflict probe, refusal kinds over the horizons and ETA of routed flights (flight-cycles, each kind once per flight per cycle): {:?}\n",
        a.not_probed[0], a.not_probed[1], a.not_probed[2], a.not_probed[3], a.horizon_refusals
    );
    let buckets = |counts: &[u64]| {
        let mut text = String::new();
        for (index, count) in counts.iter().enumerate() {
            match TRACK_AGE_EDGES_MS.get(index) {
                Some(edge) => text.push_str(&format!("up to {edge} ms {count}, ")),
                None => text.push_str(&format!("older {count}")),
            }
        }
        text
    };
    let ages = buckets(&a.track_age);
    out.push_str(&format!(
        "  conflict probe, age of the track at the cutoff, every track at every cycle (track-cycles, {} of them slower than 20 m/s): {}\n\
         \x20 conflict probe, age of the track at the cutoff, flights with a cursor derived from the track (flight-cycles): {}\n",
        a.tracks_slow,
        buckets(&a.track_age_all),
        buckets(&a.track_age_leg),
    ));
    let mut owner_cycles = [(0u64, 0u32); OWNER_STATES.len()];
    for counts in a.owner_history.values() {
        for (slot, count) in owner_cycles.iter_mut().zip(counts) {
            slot.0 += u64::from(*count);
            slot.1 += u32::from(*count > 0);
        }
    }
    let never_unit = a
        .owner_history
        .keys()
        .filter(|address| !a.owner_ever_unit.contains(address))
        .count();
    let owners: Vec<String> = OWNER_STATES
        .iter()
        .zip(owner_cycles)
        .map(|(name, (cycles, flights))| format!("{name} {cycles} ({flights})"))
        .collect();
    out.push_str(&format!(
        "  conflict probe, owner of each active flight (flight-cycles; flights at it at some cycle): {}; flights whose view never held an owner unit {} of {}\n",
        owners.join(", "),
        never_unit,
        a.owner_history.len()
    ));
    let (any, half, all) =
        a.stale_cycles
            .values()
            .fold((0u32, 0u32, 0u32), |(any, half, all), (stale, seen)| {
                (
                    any + u32::from(*stale > 0),
                    half + u32::from(*stale * 2 >= *seen && *seen > 0),
                    all + u32::from(*stale == *seen && *seen > 0),
                )
            });
    out.push_str(&format!(
        "  conflict probe, age of the track at the cutoff, routed flights (flight-cycles): {ages}; flights over the run's {} ms limit at some cycle {any}, at half their cycles or more {half}, at all {all}, of {}\n",
        a.max_track_age_ms,
        a.stale_cycles.len()
    ));
    out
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
    if let Some(a) = &r.association {
        out.push_str(&join_lines(&a.join));
        out.push_str(&far_lines(&a.join.confirm, &r.texts));
    }
    if let Some(a) = &r.association {
        out.push_str(&probe_reason_lines(a));
        out.push_str(&live_lines(a));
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
        "route conformance not judged, by reason: no route {}, one point {}, doubtful {}, position unknown {}, r95 unknown {}, before first point {}, past last point {}, time backwards {}, duplicate time {}, gap too long {}, geometry {}, in a segment after vectors {}\n",
        t.not_judged[0], t.not_judged[1], t.not_judged[2], t.not_judged[3], t.not_judged[4],
        t.not_judged[5], t.not_judged[6], t.not_judged[7], t.not_judged[8], t.not_judged[9],
        t.not_judged[10], t.not_judged[11],
    ));
    out.push_str(&format!(
        "converted routes held at the end {}, of them holding a segment that follows an open or vector leg (OA-FLT-085) {}\n",
        r.vector_routes.0, r.vector_routes.1
    ));
    out.push_str(&raised_lines(&r.conform, &r.raised));
    out
}

/// The first alerts the route conformance raised, each with the track, its distance and the route
/// (`*` marks a point that follows an open or vector leg), to diagnose them.
fn raised_lines(
    t: &oa_regional_session::route_conform::ConformTotals,
    notes: &[oa_regional_session::route_conform::RaisedNote],
) -> String {
    let degrees = |v: i32| f64::from(v) / 1e7;
    let mut out = format!(
        "route conformance alerts raised {}, noted {}:\n",
        t.raised,
        notes.len()
    );
    for note in notes {
        let route: Vec<String> = note
            .route
            .iter()
            .map(|(lat, lon, vectors)| {
                format!(
                    "{}({:.3},{:.3})",
                    if *vectors { "*" } else { "" },
                    degrees(*lat),
                    degrees(*lon)
                )
            })
            .collect();
        out.push_str(&format!(
            "  cutoff {} track {:06x} at ({:.3}, {:.3}), {:.1} NM from the route: {}\n",
            note.cutoff,
            note.address,
            degrees(note.lat_e7),
            degrees(note.lon_e7),
            f64::from(note.distance_m) / 1852.0,
            route.join(" "),
        ));
    }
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

    // Derivation: two reports of one kind kept and one of another centre's flight event: a line
    // each kind, and the sum of the three.
    // REQ: OA-REG-097
    #[test]
    #[allow(clippy::expect_used)]
    fn the_events_read_are_counted_by_kind_and_by_whether_the_run_keeps_them() {
        let line = |seq: u32, tail: &str| {
            crate::input::parse_event_line(&format!("v1\t1000\t1000\t{seq}\t{tail}"))
                .expect("a whole event line")
        };
        let zero = "00000000000000000000000000000000";
        let position = format!(
            "SURVEILLANCE\t{zero}\tABC101\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0"
        );
        let plan =
            "FLIGHT\t00000000000000000000000000000007\t000000\tZAU1\tFLIGHT\tPLAN\tPLAN00000007\t2";
        let mut read = ReadTally::default();
        read.count(&line(1, &position), true);
        read.count(&line(2, &position), true);
        read.count(&line(3, plan), false);
        assert_eq!(
            read.lines(),
            "events read\tFlight SetPlan\tanother centre's\t1\n\
             events read\tPosition\tkept\t2\n\
             events read\tall\tall\t3\n"
        );
    }
    use crate::input::{parse_event_line, Identity};

    #[allow(clippy::expect_used)]
    fn track(address: &str) -> NormalizedEvent {
        parse_event_line(&format!(
            "v1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\t{address}\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0"
        ))
        .expect("a position row")
    }

    // Derivation: a flight's dominant outcome is the one with most cycles, a tie going to the
    // name that sorts first; the cycle outcomes sum over flights; the stale counts are by flight.
    // REQ: OA-REG-097
    #[test]
    fn the_probe_reason_lines_count_cycles_and_each_flights_dominant_outcome() {
        let mut tally = oa_regional_session::probe_cycle::ProbeTally::default();
        let rows = [
            (1u32, "probed", 3u32),
            (1, "no trajectory: eta StaleTrack", 2),
            (2, "no route: none", 4),
            (3, "probed", 1),
            (3, "no trajectory: eta StaleTrack", 1),
        ];
        for (address, outcome, count) in rows {
            tally
                .outcomes
                .entry(address)
                .or_default()
                .insert(outcome.to_owned(), count);
        }
        tally.not_probed = [4, 3, 0, 2];
        tally.track_age[0] = 5;
        tally.track_age[8] = 2;
        tally.stale_cycles.insert(1, (2, 5));
        tally.stale_cycles.insert(2, (0, 4));
        tally.stale_cycles.insert(3, (2, 2));
        let text = probe_reason_lines(&tally);
        assert!(text.contains(
            "no route resolved 4, no trajectory 3, over capacity 0, no position radius 2"
        ));
        assert!(text.contains(
            "{\"no route: none\": 4, \"no trajectory: eta StaleTrack\": 3, \"probed\": 4}"
        ));
        // Flight 1 most often probed, 2 had no route, 3 ties and "no trajectory" sorts first.
        assert!(text.contains(
            "{\"no route: none\": 1, \"no trajectory: eta StaleTrack\": 1, \"probed\": 1}"
        ));
        tally.max_track_age_ms = 40_000;
        tally.track_age_all[1] = 7;
        tally.track_age_leg[4] = 3;
        tally.tracks_slow = 2;
        let text = probe_reason_lines(&tally);
        assert!(text.contains(
            "(track-cycles, 2 of them slower than 20 m/s): up to 1000 ms 0, up to 2000 ms 7,"
        ));
        assert!(text.contains("derived from the track (flight-cycles): up to 1000 ms 0, up to 2000 ms 0, up to 3000 ms 0, up to 4000 ms 0, up to 5000 ms 3,"));
        assert!(probe_reason_lines(&tally)
            .contains("flights over the run's 40000 ms limit at some cycle"));
        tally.owner_history.insert(1, [4, 0, 0, 0, 0]);
        tally.owner_history.insert(2, [0, 3, 1, 0, 0]);
        tally.owner_history.insert(3, [0, 2, 0, 0, 1]);
        tally.owner_ever_unit.insert(1);
        tally.owner_ever_unit.insert(2);
        let text = probe_reason_lines(&tally);
        assert!(text.contains(
            "known unit 4 (1), unit zero 5 (2), marked in doubt 1 (1), unit not a padded identifier 0 (0), unit source time after its availability 1 (1); flights whose view never held an owner unit 1 of 3"
        ));
        assert!(text.contains("up to 1000 ms 5,"));
        assert!(text.contains("older 2;"));
        assert!(text.contains("some cycle 2, at half their cycles or more 1, at all 1, of 3"));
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

    // Derivation: plan 1 is picked right; 2 picked wrong, and confirmed wrong; 3 once right and
    // once wrong; 4 only while no track had its address, and confirmed there; 5 and 6 have no
    // address (6 refused by another plan's address), 5 confirmed.
    // REQ: OA-FLT-083
    #[test]
    fn a_plan_on_a_wrong_aircraft_is_counted_by_the_code_and_by_the_check() {
        let mut j = oa_regional_session::plan_join::JoinTally::default();
        j.both_agree.extend([1, 3]);
        j.both_disagree.extend([(2, 20), (2, 21), (3, 30)]);
        j.both_unverifiable.insert(4);
        j.by_address.extend([1, 2]);
        j.by_code.extend([1, 3, 4, 5]);
        j.conflicts.extend([(2, 20), (6, 60)]);
        j.confirm.agree_confirmed.insert(1);
        j.confirm.disagree_confirmed.insert((2, 20));
        j.confirm.confirmed_plans.extend([1, 4, 5]);
        assert_eq!(
            wrong_aircraft_lines(&j),
            "wrong aircraft, code alone (plans): right 2, wrong 2, both at some cutoff 1, no track at the address 1, no address 2\n\
             wrong aircraft, code and position check (plans): right 1, wrong 1, both at some cutoff 0, no track at the address 1, no address 1\n\
             wrong aircraft, as the product runs (plans): joined by the address 2, drawn from a code join: other address 1, no address 1\n"
        );
    }
}
