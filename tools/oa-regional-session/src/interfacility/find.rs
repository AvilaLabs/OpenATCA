//! Which flight of our table a neighbour names (OA-IFC-032). A name that is no GUFI of a live flight
//! is looked for in the whole table: once for a statement that arrives, and at a tick once for all
//! the names there are, however many neighbours have how many flights in question.

use super::{flight_id_of, IfcError, Interfacility};
use crate::flight::{flight_live_records, flight_record, FlightDriver};
use oa_flight::{flight_is_live, key_gufi, FlightKey, PoSubject, KEY_GUFI};
use oa_ifc::{Body, FlightId, LinkState, Unit};

/// Where a flight a neighbour names is in our table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    Here(FlightKey),
    Unlike,
    Nowhere,
}

/// A name looked for in the table, and what was met of it so far.
struct Search {
    named: (u128, FlightId),
    same: Option<FlightKey>,
    several: bool,
    /// A flight has all but one of the four parts of the name.
    close: bool,
}

impl Search {
    const fn new(named: (u128, FlightId)) -> Self {
        Self {
            named,
            same: None,
            several: false,
            close: false,
        }
    }

    /// A live flight with at least three of the four parts. A flight with a GUFI of its own that is
    /// not the one stated is another flight, whatever it is called; a bound one goes before another.
    fn meets(&mut self, key: FlightKey, id: &FlightId, is_bound: impl Fn(&FlightKey) -> bool) {
        if self.named.0 != 0 && key.kind == KEY_GUFI {
            return;
        }
        if self.named.1 != *id {
            self.close = true;
            return;
        }
        match self.same {
            None => self.same = Some(key),
            Some(held) if is_bound(&held) == is_bound(&key) => self.several = true,
            Some(held) if is_bound(&held) => {}
            Some(_) => {
                self.same = Some(key);
                self.several = false;
            }
        }
    }

    const fn found(&self) -> Found {
        match self.same {
            Some(key) if !self.several => Found::Here(key),
            None if !self.close => Found::Nowhere,
            _ => Found::Unlike,
        }
    }
}

impl Interfacility {
    /// The flight a statement names: by the GUFI, which is an identity; else by the whole of the
    /// name.
    pub(super) fn find(&self, flights: &FlightDriver, named: (u128, FlightId)) -> Found {
        if let Some(found) = by_gufi(flights, named.0) {
            return found;
        }
        let mut search = Search::new(named);
        for f in flight_live_records(flights) {
            let Some(id) = flight_id_of(f) else { continue };
            if (0..4).any(|part| without(&id, part) == without(&named.1, part)) {
                search.meets(f.key, &id, |key| self.is_bound(key));
            }
        }
        search.found()
    }

    /// Binds the flight an offer or a point-out request asks about, where it is not bound yet and the
    /// table has it under the whole of the identity. Any other frame binds nothing.
    pub(super) fn bind_asked(&mut self, flights: &FlightDriver, centre: [u8; 4], frame: &[u8]) {
        let Ok(message) = oa_ifc::decode(frame) else {
            return;
        };
        let (Body::HandoffInitiate { flight, .. } | Body::PointOutRequest { flight, .. }) =
            message.body
        else {
            return;
        };
        if let Found::Here(key) = self.find(flights, (0, flight)) {
            // With no room the flight stays not bound, and the request is refused and counted.
            let _ = self.bind_key(flights, centre, key);
        }
    }

    /// Binds the flight of `key` where it is not bound yet, for point-outs by the plan of `centre`.
    pub(super) fn bind_key(
        &mut self,
        flights: &FlightDriver,
        centre: [u8; 4],
        key: FlightKey,
    ) -> Result<(), IfcError> {
        if self.is_bound(&key) {
            return Ok(());
        }
        let f = flight_record(flights, &key).ok_or(IfcError::BadFlight)?;
        let views = f.views.get(..usize::from(f.n_views)).unwrap_or(&[]);
        let source = flights.source_of(f.key.gufi, centre);
        let view = views.iter().find(|v| v.centre == source).or(views.first());
        let subject = PoSubject {
            gufi: f.key.gufi,
            address: f.address,
            centre: view.map_or(centre, |v| v.centre),
            plan_id: view.map_or([0; 12], |v| v.plan_id),
        };
        self.bind(flights, key, subject)
    }

    /// The same for every check that a tick states and that is not bound, by neighbour and place, in
    /// one pass over the table.
    pub(super) fn find_all(&self, flights: &FlightDriver) -> Vec<Vec<Found>> {
        let mut all: Vec<Vec<Found>> = Vec::with_capacity(self.neighbours.len());
        let mut places = Vec::new();
        let mut searches = Vec::new();
        for (neighbour, n) in self.neighbours.iter().enumerate() {
            let mut found = vec![Found::Nowhere; n.checks.len()];
            let up = n.link.state() == LinkState::Up;
            for (at, (slot, check)) in found.iter_mut().zip(&n.checks).enumerate() {
                if !up || !check.looked_for() {
                    continue;
                }
                match by_gufi(flights, check.named.0) {
                    Some(here) => *slot = here,
                    None => {
                        places.push((neighbour, at));
                        searches.push(Search::new(check.named));
                    }
                }
            }
            all.push(found);
        }
        self.search(flights, &mut searches);
        for ((neighbour, at), search) in places.into_iter().zip(&searches) {
            if let Some(slot) = all.get_mut(neighbour).and_then(|n| n.get_mut(at)) {
                *slot = search.found();
            }
        }
        all
    }

    /// Shows each search every live flight that has three parts of its name.
    fn search(&self, flights: &FlightDriver, searches: &mut [Search]) {
        if searches.is_empty() {
            return;
        }
        // The names in order, four times, each time without one of the parts: a flight finds those
        // it shares three parts with.
        let orders: [Vec<(Parts, usize)>; 4] = std::array::from_fn(|part| {
            let parts = searches.iter().map(|s| without(&s.named.1, part));
            let mut order: Vec<(Parts, usize)> = parts.zip(0..).collect();
            order.sort_unstable();
            order
        });
        for f in flight_live_records(flights) {
            let Some(id) = flight_id_of(f) else { continue };
            for (part, order) in orders.iter().enumerate() {
                let parts = without(&id, part);
                let from = order.partition_point(|o| o.0 < parts);
                let alike = order.iter().skip(from).take_while(|o| o.0 == parts);
                for (_, at) in alike {
                    let Some(search) = searches.get_mut(*at) else {
                        continue;
                    };
                    // The whole of a name is met in all four orders, and counts once.
                    if part == 0 || search.named.1 != id {
                        search.meets(f.key, &id, |key| self.is_bound(key));
                    }
                }
            }
        }
    }

    fn is_bound(&self, key: &FlightKey) -> bool {
        self.bound.iter().any(|b| b.key == *key)
    }
}

fn by_gufi(flights: &FlightDriver, gufi: u128) -> Option<Found> {
    let key = key_gufi(gufi);
    let live = gufi != 0 && flight_record(flights, &key).is_some_and(|f| flight_is_live(&f));
    live.then_some(Found::Here(key))
}

type Parts = ([u8; 7], u16, Unit, Unit);

/// The four parts of an identity, with one of them left blank.
fn without(id: &FlightId, part: usize) -> Parts {
    let mut parts = (id.acid, id.code, id.departure, id.destination);
    match part {
        0 => parts.0 = [0; 7],
        1 => parts.1 = 0,
        2 => parts.2 = [0; 4],
        _ => parts.3 = [0; 4],
    }
    parts
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
