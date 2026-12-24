//! The holds of the session as the runtime keeps them: the table, its commands and lists, and what
//! each cutoff says of them on the strip.

use super::{flight, surveillance, FlightDriver, FlightEvidence, RegionalRuntime};
use crate::hold_fix_time::{time_to_fix, FixTime};
use crate::route;
use crate::surveillance::ObservedTrack;

/// Gives the session its table of holds on the caller's two limits. Without this every hold
/// command is refused, and nothing is reserved. A second call is refused.
pub fn regional_enable_holds(
    runtime: &mut RegionalRuntime,
    config: oa_hold::Config,
) -> Result<(), String> {
    if runtime.holds.is_some() {
        return Err("hold limits are already set".into());
    }
    runtime.holds = Some(crate::holds::HoldSession::new(config)?);
    Ok(())
}

/// What the flight table says of one key: the name its data block shows, or `None` when it holds
/// no such flight.
pub(super) fn hold_flight_lookup(
    flights: &FlightDriver,
) -> impl Fn(&oa_flight::FlightKey) -> Option<[u8; 8]> + '_ {
    move |key| flight::flight_ownership(flights, *key).map(|record| record.ident)
}

/// Takes one hold command on the session's own entry chain, audited before it takes effect.
/// Refused, unaudited, when the session keeps no chain. See [`crate::holds`].
pub fn regional_hold(
    runtime: &mut RegionalRuntime,
    command: &crate::holds::HoldCommand,
) -> Result<crate::holds::HoldReceipt, crate::holds::HoldRefusal> {
    if runtime.failed {
        return Err(crate::holds::HoldRefusal {
            reason: "session failed; reconstruct before a hold entry".into(),
            audited: false,
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(crate::holds::HoldRefusal {
            reason: "no audit chain for this session".into(),
            audited: false,
        });
    };
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let lookup = hold_flight_lookup(&runtime.flights);
    let result = crate::holds::run(
        &mut runtime.holds,
        clock,
        &lookup,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    result
}

/// The version the flight's hold has now, 0 when it has none or the session has no table.
pub fn regional_hold_version(runtime: &RegionalRuntime, key: &oa_flight::FlightKey) -> u64 {
    runtime
        .holds
        .as_ref()
        .map_or(0, |holds| holds.version_of(key))
}

/// The due list at `now_ns`. `Ok(None)` when the session has no table, so nothing is shown.
pub fn regional_hold_list(
    runtime: &RegionalRuntime,
    now_ns: i64,
) -> Result<Option<crate::holds::HoldList>, String> {
    let lookup = hold_flight_lookup(&runtime.flights);
    match runtime.holds.as_deref() {
        None => Ok(None),
        Some(holds) => holds.list(now_ns, &lookup).map(Some),
    }
}

/// The holds at one fix, lowest altitude first. Refused with its reason when there is no table.
pub fn regional_hold_stack(
    runtime: &RegionalRuntime,
    fix: &oa_hold::FixId,
) -> Result<Vec<String>, String> {
    let lookup = hold_flight_lookup(&runtime.flights);
    match runtime.holds.as_deref() {
        None => Err(crate::holds::NOT_CONFIGURED.to_owned()),
        Some(holds) => holds.stack(fix, &lookup),
    }
}

/// Whether the strip has told of an item not entered for a hold ([`crate::hold_watch`]).
pub(crate) fn regional_hold_told(runtime: &RegionalRuntime) -> bool {
    let holds = runtime.holds.as_deref();
    holds.is_some_and(crate::holds::HoldSession::has_told)
}

/// Works out when each aircraft with a hold reaches the hold's fix, from the tracks and the flights of
/// this cutoff, and sets what the strip says of the holds: once per cutoff, at its session clock.
pub(super) fn take_hold_notice(
    runtime: &mut RegionalRuntime,
    flights: &[FlightEvidence],
    tracks: &[ObservedTrack],
    now_ns: i64,
) {
    let notice = match runtime.holds.take() {
        None => None,
        Some(mut holds) => {
            let times = hold_times(runtime, &holds.flights(), flights, tracks, now_ns);
            holds.watch(now_ns, &times);
            let notice = holds.cutoff_notice(now_ns, &hold_flight_lookup(&runtime.flights));
            runtime.holds = Some(holds);
            notice
        }
    };
    surveillance::set_hold_notice(&mut runtime.surveillance, notice);
}

/// The time to the fix for each of `holds` (a flight's GUFI, the hold's number and its fix, in the
/// order of the GUFI) whose aircraft has a track this cutoff, with its number, ascending.
fn hold_times(
    runtime: &RegionalRuntime,
    holds: &[(u128, u64, oa_hold::FixId)],
    flights: &[FlightEvidence],
    tracks: &[ObservedTrack],
    now_ns: i64,
) -> Vec<(u64, FixTime)> {
    let mut times = Vec::with_capacity(holds.len());
    if holds.is_empty() {
        return times;
    }
    let interval_ms = runtime
        .probe_workspace
        .lock()
        .map_or(route::LIVE_ADSB_INTERVAL_MS, |w| w.source_interval_ms);
    let derive = surveillance::route_conform_limit_m(&runtime.surveillance).map(|limit_m| {
        route::LegDerive {
            limit_m,
            held: None,
        }
    });
    for (row, track) in flights.iter().zip(tracks) {
        let Some(view) = row.view.as_deref() else {
            continue;
        };
        let Ok(at) = holds.binary_search_by_key(&view.gufi, |hold| hold.0) else {
            continue;
        };
        let Some((_, handle, fix)) = holds.get(at) else {
            continue;
        };
        let time = route::prepare_route_issue_with_leg(
            &runtime.routes,
            view,
            track,
            now_ns,
            runtime.frame_sequence,
            derive,
        )
        .map(|issue| issue.with_max_track_age_ms(route::max_track_age_ms(interval_ms)))
        .map_or(FixTime::Unknown("NO ROUTE"), |issue| {
            time_to_fix(&route::prepared_input(&issue), fix)
        });
        times.push((*handle, time));
    }
    times.sort_unstable_by_key(|time| time.0);
    // One aircraft address may be two tracks: the first is kept.
    times.dedup_by_key(|time| time.0);
    times
}

#[cfg(test)]
#[path = "hold_entries_tests.rs"]
mod tests;
