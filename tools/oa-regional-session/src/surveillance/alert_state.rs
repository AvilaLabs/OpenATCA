//! The state of the surveillance's alert nets as bytes (OA-REG-153), a part at a time
//! ([`PARTS`]).

use super::*;
use crate::emergency_marks::{emergency_table_decode, emergency_table_encode};
use crate::msaw_bridge::{
    checkpoint_clone as msaw_clone, regional_msaw_net_policy, regional_msaw_state_decode,
    regional_msaw_state_encode, RegionalMsaw,
};
use crate::route_conform::RouteConform;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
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
        5 => {
            enc.i64(s.flight_heard_ns);
            level_bust_encode(&s.alt_conform, &s.alt_raised, &s.ground, enc);
            s.row_notes.encode(enc);
        }
        6 => route_encode(s.route_conform.as_deref(), enc),
        _ => msaw_encode(s.msaw.as_ref(), enc),
    }
}

/// Reads part `part` as [`encode`] wrote it into `s`, a surveillance of the same configuration:
/// each table is made as the session makes it, and takes the place of the one held. A refusal
/// leaves that part of `s` not to be used.
pub(crate) fn decode(
    s: &mut Surveillance,
    part: usize,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let refused = |field: &'static str| move |_| CodecError::BadValue(field);
    match part {
        0 => {
            let ca = oa_ca::ca_decode(&oa_ca::ca_config(&s.ca), dec)?;
            let mut alerts =
                alert_log_new(s.alerts.capacity).map_err(refused("alerts.capacity"))?;
            oa_ca::alert_log_decode(&mut alerts, dec)?;
            let mut events =
                event_log_new(s.events.capacity).map_err(refused("events.capacity"))?;
            oa_ca::event_log_decode(&mut events, dec)?;
            (s.ca, s.alerts, s.events) = (ca, alerts, events);
        }
        1 => {
            let mut states =
                state_table_for(s.msaw.as_ref()).map_err(|_| CodecError::BadValue("states"))?;
            state_table_decode(&mut states, dec)?;
            s.states = states;
        }
        2 => {
            let mut inhibits = Box::new(inhibits_new());
            inhibit_table_decode(&mut inhibits, dec)?;
            s.inhibits = inhibits;
        }
        3 => {
            let mut ended = Box::new(crate::alert_control::EndedControls::new());
            ended_decode(&mut ended, dec)?;
            s.ended_controls = ended;
        }
        4 => s.emergency_marks.restore(emergency_table_decode(dec)?),
        5 => {
            let (mut conform, mut raised) = (BTreeMap::new(), BTreeMap::new());
            let max = s.profile.max_tracks;
            s.flight_heard_ns = dec.i64()?;
            level_bust_decode(max, &mut conform, &mut raised, &mut s.ground, dec)?;
            (s.alt_conform, s.alt_raised) = (conform, raised);
            s.row_notes = ca_rows::RowNotes::decode(max, dec)?;
        }
        6 => {
            let held = s.route_conform.as_deref().map(RouteConform::setup);
            let configured = dec.bool()?;
            refuse_unless(configured == held.is_some(), "route.configured")?;
            let max = s.profile.max_tracks;
            s.route_conform = held
                .map(|setup| {
                    let mut route = RouteConform::new(setup, max)
                        .map_err(|_| CodecError::BadValue("route.setup"))?;
                    route.decode(dec)?;
                    Ok::<_, CodecError>(Box::new(route))
                })
                .transpose()?;
        }
        _ => {
            let configured = dec.bool()?;
            refuse_unless(configured == s.msaw.is_some(), "msaw.configured")?;
            if let Some(held) = &s.msaw {
                let mut service = msaw_clone(held).map_err(|_| CodecError::BadValue("msaw"))?;
                regional_msaw_state_decode(&mut service, dec)?;
                s.msaw = Some(service);
            }
        }
    }
    Ok(())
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
