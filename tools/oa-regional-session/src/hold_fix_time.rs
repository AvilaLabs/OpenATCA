//! When an aircraft with a hold reaches the hold's fix, from its track and its stored route.
//!
//! JO 7110.65BB, Change 3, paragraph 4-6-1 has the holding instructions issued at least 5 minutes
//! before the aircraft is estimated to reach the clearance limit. The estimate here is the trajectory
//! library's: the distance along the route at the present groundspeed, with no wind and no slowing for
//! the hold, so an aircraft that slows arrives later than it says.

use oa_flight::trajectory as t;
use oa_hold::FixId;

/// An aircraft this near its fix has reached it: 2 NM, ours. An aircraft that holds passes over the fix
/// each turn, and one at 480 kt is this near for 30 s.
const REACHED_M: f64 = 3_704.0;

/// When the aircraft reaches the fix, in milliseconds on the session clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixTime {
    /// Along the route.
    Along(i64),
    /// The way there is not known; not before this, the straight line at the present groundspeed.
    NotBefore(i64),
    /// The fix is on the route and not ahead of the aircraft.
    NotAhead,
    /// The aircraft is at the fix.
    AtFix,
    Unknown(&'static str),
}

/// The time at `fix` for the flight of `input`, whose own target is not read.
pub(crate) fn time_to_fix(input: &t::TrajectoryIssueInput<'_>, fix: &FixId) -> FixTime {
    let named = |point: &&t::RoutePoint| {
        let (name, tail) = point.fix.ident.bytes.split_at(fix.len());
        name == fix && tail.iter().all(|b| *b == 0)
    };
    let Some(target) = input.points.iter().find(named) else {
        return FixTime::Unknown("NOT ON ROUTE");
    };
    let fixes = || input.points.iter().filter(named);
    let nearest_m = nearest_m(&input.track, fixes());
    if nearest_m <= REACHED_M && track_recent(input) {
        return FixTime::AtFix;
    }
    if fixes().any(|point| point.fix != target.fix) {
        return straight(input, nearest_m);
    }
    let out = t::issue_trajectory(&t::TrajectoryIssueInput {
        eta_target: t::EtaTarget {
            present: true,
            fix: target.fix,
        },
        ..*input
    });
    match out.eta.refusal {
        t::Refusal::None if out.eta.available == t::Availability::Available => {
            FixTime::Along(out.eta.eta_ms)
        }
        t::Refusal::EtaTargetNotFound => FixTime::NotAhead,
        t::Refusal::ActiveLegUnknown
        | t::Refusal::AmbiguousActiveLeg
        | t::Refusal::AmbiguousEtaTarget
        | t::Refusal::UnsupportedGeometry => straight(input, nearest_m),
        t::Refusal::StaleTrack => FixTime::Unknown("TRACK OLD"),
        t::Refusal::NoGroundspeed => FixTime::Unknown("NO SPEED"),
        _ => FixTime::Unknown("NO ROUTE"),
    }
}

/// Whether the track is recent enough for the trajectory library, by its own limit.
fn track_recent(input: &t::TrajectoryIssueInput<'_>) -> bool {
    let age_ms = input.cutoff_ms.saturating_sub(input.track.newest_source_ms);
    (0..=input.max_track_age_ms).contains(&age_ms)
}

/// The length of the straight line from the track to the nearest of `fixes`.
fn nearest_m<'a>(track: &t::CurrentTrack, fixes: impl Iterator<Item = &'a t::RoutePoint>) -> f64 {
    let place = |lat_e7: i32, lon_e7: i32| t::Place {
        lat_deg: f64::from(lat_e7) / 1e7,
        lon_deg: f64::from(lon_e7) / 1e7,
    };
    let here = place(track.lat_e7, track.lon_e7);
    fixes
        .map(|p| t::great_circle_m(here, place(p.lat_e7, p.lon_e7)))
        .fold(f64::INFINITY, f64::min)
}

/// The time over `metres` at the present groundspeed.
fn straight(input: &t::TrajectoryIssueInput<'_>, metres: f64) -> FixTime {
    let speed = input.track.groundspeed_mmps;
    if !track_recent(input) {
        return FixTime::Unknown("TRACK OLD");
    }
    if speed == 0 || speed == t::NO_SPEED_MMPS {
        return FixTime::Unknown("NO SPEED");
    }
    // Metres over millimetres a second: a million is a second in milliseconds. At most half the
    // earth at 1 mm/s, which is within the range of the cast.
    let ahead_ms = (metres / f64::from(speed) * 1e6) as i64;
    FixTime::NotBefore(input.track.state_ms.saturating_add(ahead_ms))
}

#[cfg(test)]
#[path = "hold_fix_time_tests.rs"]
mod tests;
