//! The state of the surveillance's alert nets as bytes (OA-REG-153), a part at a time
//! ([`PARTS`]).

use super::*;
use crate::emergency_marks::{emergency_table_decode, emergency_table_encode};
use crate::msaw_bridge::{
    checkpoint_clone as msaw_clone, regional_msaw_net_policy, regional_msaw_state_decode,
    regional_msaw_state_encode, RegionalMsaw,
};
use crate::route_conform::RouteConform;
use oa_field_codec::{refuse_unless, Dec, Enc};
use oa_safety::inhibit::{inhibit_table_decode, inhibit_table_encode};
use oa_safety::net::{state_table_decode, state_table_encode, state_table_new};

mod ended;
mod level_bust;

use ended::{ended_decode, ended_encode};
pub(super) use level_bust::{level_bust_decode, level_bust_encode};

/// The parts, in the order of [`encode`]'s index.
pub(crate) const PARTS: [&str; 8] = [
    "conflict_alert",
    "net_state_table",
    "inhibit_table",
    "ended_controls",
    "emergency_marks",
    "level_bust",
    "route_conformance",
    "terrain_warning",
];

/// A copy of a list with the room the list has.
pub(super) fn clone_with_room<T: Clone>(list: &Vec<T>) -> Result<Vec<T>, String> {
    crate::checkpoint::clone_vec(list, list.capacity())
}

/// The nets' state table as a session makes it: with terrain warning, the terrain net's staleness
/// limits, else the session's own.
pub(super) fn state_table_for(msaw: Option<&RegionalMsaw>) -> Result<StateTable, String> {
    let (stale_ns, future_ns) = msaw.map_or((10 * SECOND_NS, 0), regional_msaw_net_policy);
    state_table_new(stale_ns, future_ns).map_err(err)
}

/// Appends part `part` of [`PARTS`].
pub(crate) fn encode(s: &Surveillance, part: usize, enc: &mut Enc) {
    match part {
        0 => {
            oa_ca::ca_encode(&s.ca, enc);
            oa_ca::alert_log_encode(&s.alerts, enc);
            oa_ca::event_log_encode(&s.events, enc);
        }
        1 => state_table_encode(&s.states, enc),
        2 => inhibit_table_encode(&s.inhibits, enc),
        3 => ended_encode(&s.ended_controls, enc),
        4 => emergency_table_encode(&s.emergency_marks, enc),
        5 => level_bust_encode(&s.alt_conform, &s.alt_raised, &s.ground, enc),
        6 => route_encode(s.route_conform.as_deref(), enc),
        _ => msaw_encode(s.msaw.as_ref(), enc),
    }
}

/// Reads part `part` as [`encode`] wrote it from `s`, into tables made as the session makes them
/// for its configuration, and writes what was read again.
pub(crate) fn rewrite(s: &Surveillance, part: usize, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let name = PARTS.get(part).copied().unwrap_or("alert");
    let refused = |e: oa_field_codec::CodecError| format!("{name} state: {}", e.text());
    let mut dec = Dec::new(bytes);
    let mut again = Enc::new();
    match part {
        0 => {
            let ca = oa_ca::ca_decode(&oa_ca::ca_config(&s.ca), &mut dec).map_err(refused)?;
            let mut alerts = alert_log_new(s.alerts.capacity).map_err(str::to_owned)?;
            oa_ca::alert_log_decode(&mut alerts, &mut dec).map_err(refused)?;
            let mut events = event_log_new(s.events.capacity).map_err(str::to_owned)?;
            oa_ca::event_log_decode(&mut events, &mut dec).map_err(refused)?;
            oa_ca::ca_encode(&ca, &mut again);
            oa_ca::alert_log_encode(&alerts, &mut again);
            oa_ca::event_log_encode(&events, &mut again);
        }
        1 => {
            let mut states = state_table_for(s.msaw.as_ref())?;
            state_table_decode(&mut states, &mut dec).map_err(refused)?;
            state_table_encode(&states, &mut again);
        }
        2 => {
            let mut inhibits = Box::new(inhibits_new());
            inhibit_table_decode(&mut inhibits, &mut dec).map_err(refused)?;
            inhibit_table_encode(&inhibits, &mut again);
        }
        3 => {
            let mut ended = Box::new(crate::alert_control::EndedControls::new());
            ended_decode(&mut ended, &mut dec).map_err(refused)?;
            ended_encode(&ended, &mut again);
        }
        4 => {
            let marks = emergency_table_decode(&mut dec).map_err(refused)?;
            emergency_table_encode(&marks, &mut again);
        }
        5 => {
            let (mut conform, mut raised) = (BTreeMap::new(), BTreeMap::new());
            let mut ground = GroundRule {
                col: Vec::new(),
                alt_on_ground: 0,
                alt_alerts_raised: 0,
            };
            let max = s.profile.max_tracks;
            level_bust_decode(max, &mut conform, &mut raised, &mut ground, &mut dec)
                .map_err(refused)?;
            level_bust_encode(&conform, &raised, &ground, &mut again);
        }
        6 => {
            let held = s.route_conform.as_deref().map(RouteConform::setup);
            let configured = dec.bool().map_err(refused)?;
            refuse_unless(configured == held.is_some(), "route.configured").map_err(refused)?;
            let route = held
                .map(|setup| {
                    let mut route =
                        RouteConform::new(setup, s.profile.max_tracks).map_err(|e| e.text())?;
                    route.decode(&mut dec).map_err(refused)?;
                    Ok::<_, String>(route)
                })
                .transpose()?;
            route_encode(route.as_ref(), &mut again);
        }
        _ => {
            let configured = dec.bool().map_err(refused)?;
            refuse_unless(configured == s.msaw.is_some(), "msaw.configured").map_err(refused)?;
            let service = s
                .msaw
                .as_ref()
                .map(|held| {
                    let mut service = msaw_clone(held)?;
                    regional_msaw_state_decode(&mut service, &mut dec).map_err(refused)?;
                    Ok::<_, String>(service)
                })
                .transpose()?;
            msaw_encode(service.as_ref(), &mut again);
        }
    }
    dec.finish().map_err(refused)?;
    Ok(again.bytes)
}

/// Whether the run has route conformance, then what it holds.
fn route_encode(route: Option<&RouteConform>, enc: &mut Enc) {
    enc.bool(route.is_some());
    if let Some(route) = route {
        route.encode(enc);
    }
}

/// Whether the run has terrain warning, then what it holds.
fn msaw_encode(service: Option<&RegionalMsaw>, enc: &mut Enc) {
    enc.bool(service.is_some());
    if let Some(service) = service {
        regional_msaw_state_encode(service, enc);
    }
}
