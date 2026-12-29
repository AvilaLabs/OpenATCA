//! The words the strip gives an item set aside. Class: shell.

/// The name the strip gives a set-aside item: the plan id of a filed route, else the aircraft.
pub(super) fn refused_item_name(event: &crate::input::NormalizedEvent) -> String {
    if let crate::input::EventKind::FiledRoute { plan_id, .. } = event.kind {
        let end = plan_id
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(plan_id.len());
        let name: String = plan_id
            .get(..end)
            .unwrap_or(&[])
            .iter()
            .filter(|b| b.is_ascii_graphic())
            .map(|b| char::from(*b))
            .collect();
        if !name.is_empty() {
            return name;
        }
    }
    format!("{:06X}", event.identity.aircraft_address & 0x00ff_ffff)
}

pub(super) fn refused_reason_word(reasons: u16) -> &'static str {
    if reasons & oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS != 0 {
        "AMBIGUOUS FIX"
    } else if reasons & oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID != 0 {
        "ROUTE REFUSED"
    } else if reasons & oa_quarantine::REASON_RESOURCE_LIMIT != 0 {
        "TABLE FULL"
    } else if reasons & oa_quarantine::REASON_IDENTITY_OR_LOCATION_CONFLICT != 0 {
        "CONFLICT"
    } else {
        "INPUT INVALID"
    }
}
