//! The runtime's handling of a filed route whose text is NAS route text (OA-FLT-073): the flight
//! it belongs to, the level its airways are checked at, and the counts of what became of it.
//!
//! A route text names no aircraft address of its own. Its key is the flight's own full key from
//! the flight table, found by the GUFI; a text for a GUFI the table does not hold is quarantined
//! and counted (`route_for_unknown_flight`). All or nothing: a text the resolver refuses in any
//! element leaves the flight with no route from it, counted by the refusal's name.

use crate::flight::{flight_view_for_gufi, FlightDriver, SharedFlightView};
use crate::input::{EventKind, NormalizedEvent, NO_REQUESTED_ALTITUDE};
use crate::route::{self, NasOutcome, NasStage, RouteStage, RouteStore};
use oa_airspace::core::model::Model;
use oa_airspace::shell::route_parse::MagneticVariationSource;
use std::collections::BTreeMap;

/// Where a route text's level came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelSource {
    /// The plan's requested altitude.
    Requested,
    /// The flight's assigned altitude, the plan carrying none.
    Assigned,
    /// Neither: the text's airways are refused.
    Neither,
}

/// What became of the NAS route texts of a session, by outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NasRouteCounts {
    /// Texts put to the resolver.
    pub texts: u64,
    /// Texts that resolved whole; each leaves a route revision for the flight.
    pub resolved: u64,
    /// Texts the resolver refused, by the refusal's name.
    pub refused: BTreeMap<&'static str, u64>,
    /// Texts for a GUFI the flight table does not hold, quarantined.
    pub route_for_unknown_flight: u64,
    /// Texts for a flight whose address is anonymous (above 24 bits), so no key, quarantined. A
    /// flight with no address is keyed by its plan with address 0 (OA-FLT-084).
    pub route_for_flight_without_key: u64,
    /// Texts resolved at the plan's requested altitude.
    pub level_requested: u64,
    /// Texts resolved at the flight's assigned altitude, the plan carrying none.
    pub level_assigned: u64,
    /// Texts with neither altitude.
    pub level_neither: u64,
}

/// The NAS route state of a runtime: the navaids' magnetic variations and the counts.
#[derive(Clone, Debug, Default)]
pub struct NasRouteState {
    pub variations: Vec<MagneticVariationSource>,
    pub counts: NasRouteCounts,
    /// The texts put to the resolver by GUFI, with the source time of each (milliseconds), kept
    /// only when a run asks for them to diagnose a plan (`None` otherwise: nothing is kept).
    pub kept: Option<std::collections::BTreeMap<u128, Vec<(i64, String)>>>,
}

/// A filed route's text is NAS route text, not the instruction grammar (`FIX:`, `DCT:`, `AWY:`,
/// `PROC:` tokens, each with a colon; NAS text has none). Ours: the colon is the whole rule.
pub fn is_nas_text(text: &[u8]) -> bool {
    !text.contains(&b':')
}

/// The level a flight's route text is resolved at: the plan's requested altitude, else the
/// flight's assigned altitude when it is one simple value, else none.
pub fn level_for(requested_ft: i32, view: &SharedFlightView) -> (Option<i32>, LevelSource) {
    if requested_ft != NO_REQUESTED_ALTITUDE && requested_ft > 0 {
        return (Some(requested_ft), LevelSource::Requested);
    }
    if view.assigned.form == oa_flight::ALT_SIMPLE && view.assigned.a_ft > 0 {
        return (Some(view.assigned.a_ft), LevelSource::Assigned);
    }
    (None, LevelSource::Neither)
}

/// Stages a NAS route text; any other item goes the existing way.
pub fn stage(
    store: &RouteStore,
    model: &Model,
    flights: &mut FlightDriver,
    state: &mut NasRouteState,
    event: &NormalizedEvent,
    texts: &crate::input::RouteTexts,
) -> Result<RouteStage, String> {
    let EventKind::FiledRoute {
        text,
        requested_altitude_ft,
        ..
    } = event.kind
    else {
        return route::route_stage_event(store, model, event, texts);
    };
    let used = texts.get(text).unwrap_or(&[]);
    if event.source != crate::input::SourceKind::Route || !is_nas_text(used) {
        return route::route_stage_event(store, model, event, texts);
    }
    let cutoff_ms = event.receipt_ns / 1_000_000;
    let Ok(view) =
        flight_view_for_gufi(flights, event.identity.flight_gufi, event.centre, cutoff_ms)
    else {
        state.counts.route_for_unknown_flight += 1;
        return Ok(RouteStage::Refusal {
            reason: oa_quarantine::REASON_IDENTITY_OR_LOCATION_CONFLICT,
            fence: None,
        });
    };
    // A plan that states no address is keyed with 0 (OA-FLT-084); an anonymous address has none.
    if view.address > 0x00ff_ffff {
        state.counts.route_for_flight_without_key += 1;
        return Ok(RouteStage::Refusal {
            reason: oa_quarantine::REASON_IDENTITY_OR_LOCATION_CONFLICT,
            fence: None,
        });
    }
    // The event is staged as the flight's own: its address, centre and plan, from the table.
    let mut keyed = *event;
    keyed.identity.aircraft_address = view.address;
    keyed.centre = view.centre;
    if let EventKind::FiledRoute { plan_id, .. } = &mut keyed.kind {
        *plan_id = view.plan_id;
    }
    if let Some(kept) = state.kept.as_mut() {
        kept.entry(event.identity.flight_gufi).or_default().push((
            event.source_ns / 1_000_000,
            String::from_utf8_lossy(used).into_owned(),
        ));
    }
    let (level_ft, source) = level_for(requested_altitude_ft, &view);
    let nas = NasStage {
        level_ft,
        variations: &state.variations,
        outcome: std::cell::Cell::new(None),
    };
    let staged = route::route_stage_event_with(store, model, &keyed, texts, Some(&nas))?;
    let counts = &mut state.counts;
    counts.texts += 1;
    match source {
        LevelSource::Requested => counts.level_requested += 1,
        LevelSource::Assigned => counts.level_assigned += 1,
        LevelSource::Neither => counts.level_neither += 1,
    }
    match nas.outcome.get() {
        Some(NasOutcome::Resolved) => counts.resolved += 1,
        Some(NasOutcome::Refused(name)) => *counts.refused.entry(name).or_default() += 1,
        None => {}
    }
    Ok(staged)
}
