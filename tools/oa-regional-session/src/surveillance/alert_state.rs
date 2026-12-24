//! The state of the alert nets as bytes (OA-REG-153): conflict alert with its two logs, the
//! nets' state table and the inhibition table. A session that holds alert state not written here
//! is refused by name.

use super::*;
use oa_field_codec::{Dec, Enc};
use oa_safety::inhibit::{inhibit_table_decode, inhibit_table_encode};
use oa_safety::net::{state_table_decode, state_table_encode};

/// The parts, in the order of [`encode`]'s index.
pub(crate) const PARTS: [&str; 3] = ["conflict_alert", "net_state_table", "inhibit_table"];

/// A copy of a list with the room the list has.
pub(super) fn clone_with_room<T: Clone>(list: &Vec<T>) -> Result<Vec<T>, String> {
    crate::checkpoint::clone_vec(list, list.capacity())
}

/// The first alert state of this surveillance that no part writes, by name.
pub(crate) fn unwritten(s: &Surveillance) -> Option<&'static str> {
    let ended = crate::alert_control::EndedControls::new();
    [
        ("terrain warning", s.msaw.is_some()),
        ("wake cues", s.wake.is_some()),
        ("mode C intruder alert", s.keep_withheld_rows),
        ("emergency marks", s.emergency_marks != Default::default()),
        ("ended controls", *s.ended_controls != ended),
        ("route conformance", s.route_conform.is_some()),
        (
            "level bust",
            !s.alt_conform.is_empty() || !s.alt_raised.is_empty(),
        ),
    ]
    .into_iter()
    .find_map(|(name, held)| held.then_some(name))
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
        _ => inhibit_table_encode(&s.inhibits, enc),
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
            let mut states = state_table_new(10 * SECOND_NS, 0).map_err(|e| format!("{e:?}"))?;
            state_table_decode(&mut states, &mut dec).map_err(refused)?;
            state_table_encode(&states, &mut again);
        }
        _ => {
            let mut inhibits = Box::new(inhibits_new());
            inhibit_table_decode(&mut inhibits, &mut dec).map_err(refused)?;
            inhibit_table_encode(&inhibits, &mut again);
        }
    }
    dec.finish().map_err(refused)?;
    Ok(again.bytes)
}
