//! What the sectors need of the flight table (shell, OA-FLT-063).

use super::{drawable_unit, flight_ident, FlightDriver};
use oa_flight::{DOUBT_HANDOFF, DOUBT_OWNER, HO_ACCEPTED, HO_OFFERED};

/// What the sectors need of every flight in the table, in slot order: the key, the name the data
/// block shows, the owner and the handoff, read as the ownership line reads them. A freed slot is
/// left out. One pass; nothing is counted. `joined` (a sector config) names as the config writes.
pub fn flight_sector_facts(driver: &FlightDriver, joined: bool) -> Vec<crate::sectors::FlightFact> {
    use crate::sectors::{FlightFact, HandoffFact, OwnerFact};
    let table = &driver.table;
    let mut free = vec![false; table.flights.len()];
    for slot in &table.free {
        if let Some(mark) = usize::try_from(*slot).ok().and_then(|at| free.get_mut(at)) {
            *mark = true;
        }
    }
    table
        .flights
        .iter()
        .zip(free)
        .filter(|(_, freed)| !freed)
        .map(|(flight, _)| {
            let named = |u| crate::positions::written_if(joined, u);
            let owner_drawn = drawable_unit(&named(flight.owner));
            let owner = if flight.owner == [0; 8] && flight.doubt & DOUBT_OWNER == 0 {
                OwnerFact::Unstated
            } else if flight.doubt & DOUBT_OWNER != 0 || !owner_drawn {
                OwnerFact::Doubtful
            } else {
                OwnerFact::Stated(named(flight.owner))
            };
            let pending = match flight.ho_state {
                HO_OFFERED | HO_ACCEPTED => Some(named(flight.ho_to)),
                _ => None,
            };
            let handoff = match pending {
                _ if flight.doubt & DOUBT_HANDOFF != 0 => HandoffFact::Doubtful,
                Some(to) if !drawable_unit(&to) || to == [0; 8] => HandoffFact::Doubtful,
                Some(to) => HandoffFact::Open { to },
                None => HandoffFact::None,
            };
            FlightFact {
                key: flight.key,
                ident: flight_ident(flight),
                owner,
                handoff,
            }
        })
        .collect()
}
