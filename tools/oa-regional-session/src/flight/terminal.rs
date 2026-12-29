//! The plans a terminal facility takes from its parent centers (OA-FLT-098). A view handed out keeps
//! the center it is of; for the facility's own code, the lookups give the view of the center the
//! flight was taken from. Core: no allocation past the reserved room.

use oa_airspace::model::{str_or_empty, Model};
use oa_field_codec::{CodecError, Dec, Enc};
use oa_flight::{
    flight_get, view_of, Flight, Op, View, KEY_GUFI, OP_HO_FEED, OP_HO_INITIATE, OP_HO_TAKE,
    OP_OWNER, ST_CANCELLED, ST_COMPLETED, ST_DROPPED,
};

use super::FlightDriver;
use crate::state_column::{column_decode, column_encode};

/// What the facility's adaptation says of whose plans are its own.
#[derive(Clone, Debug)]
struct Facility {
    code: [u8; 4],
    /// The parent centers, the preferred first.
    parents: Vec<[u8; 4]>,
    /// The units a center calls ours, as `(center, unit)`.
    units: Vec<([u8; 4], [u8; 4])>,
    /// The identifiers of the airports served, ascending.
    airports: Vec<[u8; 12]>,
}

/// A flight the facility has taken, or that a center has named a unit of ours for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Taken {
    gufi: u128,
    /// The center whose view is the facility's; zero while no parent holds one.
    from: [u8; 4],
    /// The center that last named a unit of ours; zero for none.
    named: [u8; 4],
}

/// The facility, none for a center's session, and the flights of it, ascending by GUFI.
#[derive(Clone, Debug, Default)]
pub(super) struct Terminal {
    facility: Option<Box<Facility>>,
    taken: Vec<Taken>,
}

/// A code or identifier padded with zeros; `None` when it is longer.
fn padded<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    out.get_mut(..text.len())?.copy_from_slice(text.as_bytes());
    Some(out)
}

fn facility_of(model: &Model, centre: [u8; 4]) -> Option<Facility> {
    let terminal = model.terminal.as_ref()?;
    let code = padded(&terminal.facility).filter(|code| *code == centre)?;
    let parents = terminal.parents.iter().filter_map(|p| padded(p)).collect();
    let units = (terminal.units.iter())
        .filter_map(|u| Some((padded(&u.center)?, padded(&u.unit)?)))
        .collect();
    let points = &model.points;
    let mut airports: Vec<[u8; 12]> = (terminal.airports.iter())
        .flat_map(|ix| [points.ident.get(ix.row()), points.alt_ident.get(ix.row())])
        .flatten()
        .map(|ix| str_or_empty(&model.strings, *ix))
        .filter(|ident| !ident.is_empty())
        .filter_map(padded)
        .collect();
    airports.sort_unstable();
    Some(Facility {
        code,
        parents,
        units,
        airports,
    })
}

/// Has the driver take plans for the terminal facility of `model`, when `centre` is its code.
pub(crate) fn take_from_parents(driver: &mut FlightDriver, model: &Model, centre: [u8; 4]) {
    let terminal = &mut driver.terminal;
    if terminal.facility.is_some() {
        return;
    }
    terminal.facility = facility_of(model, centre).map(Box::new);
    if terminal.facility.is_some() {
        let room = driver.capacity.saturating_sub(terminal.taken.len());
        terminal.taken.reserve_exact(room);
    }
}

impl Facility {
    fn has_unit(&self, centre: [u8; 4], unit: [u8; 8]) -> bool {
        let code = unit.first_chunk::<4>();
        code.is_some_and(|code| self.units.contains(&(centre, *code)))
    }

    /// Whether the handoff or the control `op` states names a unit of ours.
    fn named_by(&self, op: &Op) -> bool {
        matches!(op.kind, OP_OWNER | OP_HO_FEED | OP_HO_INITIATE..=OP_HO_TAKE)
            && [op.unit_a, op.unit_b]
                .iter()
                .any(|unit| self.has_unit(op.centre, *unit))
    }

    fn serves(&self, flight: &Flight) -> bool {
        [flight.dep, flight.arr]
            .iter()
            .any(|end| self.airports.binary_search(end).is_ok())
    }

    /// The center whose view the facility takes: the one that named it, else the one it has, else
    /// the first listed, of those that hold the plan unended. With none, the one it has stays.
    fn source(&self, flight: &Flight, held: Taken) -> [u8; 4] {
        let live = |centre: &[u8; 4]| {
            view_of(flight, centre)
                .is_some_and(|view| !matches!(view.state, ST_COMPLETED | ST_CANCELLED | ST_DROPPED))
        };
        [held.named, held.from]
            .iter()
            .chain(&self.parents)
            .find(|centre| live(centre))
            .copied()
            .unwrap_or(held.from)
    }
}

/// Takes the flight of `op` once the table has had it, if it is the facility's: a listed center
/// holds it, and a handoff or the control names a unit of ours, or its plan begins or ends at an
/// airport served.
pub(super) fn note(driver: &mut FlightDriver, op: &Op) {
    let Terminal { facility, taken } = &mut driver.terminal;
    let Some(facility) = facility else {
        return;
    };
    if op.key.kind != KEY_GUFI {
        return;
    }
    let Some(flight) = flight_get(&driver.table, &op.key) else {
        return;
    };
    let gufi = op.key.gufi;
    let named = facility.named_by(op);
    let at = taken.binary_search_by_key(&gufi, |t| t.gufi);
    let mut held = match at.ok().and_then(|at| taken.get(at)) {
        Some(held) => *held,
        None if named || facility.serves(&flight) => Taken {
            gufi,
            from: [0; 4],
            named: [0; 4],
        },
        None => return,
    };
    if named {
        held.named = op.centre;
    }
    held.from = facility.source(&flight, held);
    match at {
        Ok(at) => {
            if let Some(slot) = taken.get_mut(at) {
                *slot = held;
            }
        }
        // One row for each flight the table holds, which bounds the list.
        Err(at)
            if held
                != (Taken {
                    from: [0; 4],
                    named: [0; 4],
                    ..held
                }) =>
        {
            taken.insert(at, held);
        }
        Err(_) => {}
    }
}

impl Terminal {
    fn held(&self, gufi: u128) -> Option<&Taken> {
        let at = self.taken.binary_search_by_key(&gufi, |t| t.gufi);
        at.ok().and_then(|at| self.taken.get(at))
    }

    /// Drops the row of a flight the table has removed.
    pub(super) fn forget(&mut self, gufi: u128) {
        if let Ok(at) = self.taken.binary_search_by_key(&gufi, |t| t.gufi) {
            self.taken.remove(at);
        }
    }

    pub(super) fn encode(&self, enc: &mut Enc) {
        column_encode(enc, &self.taken, |e, taken| {
            e.u128(taken.gufi);
            e.raw(&taken.from);
            e.raw(&taken.named);
        });
    }

    pub(super) fn decode(&mut self, most: usize, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        column_decode(dec, &mut self.taken, 0..=most, "taken", |d| {
            Ok(Taken {
                gufi: d.u128()?,
                from: d.arr()?,
                named: d.arr()?,
            })
        })
    }
}

impl FlightDriver {
    /// The center whose view is that of `centre` for the flight: `centre` itself, but for the
    /// terminal facility the center it took the flight from, and none while it has not.
    pub(crate) fn source_of(&self, gufi: u128, centre: [u8; 4]) -> [u8; 4] {
        match &self.terminal.facility {
            Some(facility) if facility.code == centre => {
                self.terminal.held(gufi).map_or([0; 4], |held| held.from)
            }
            _ => centre,
        }
    }

    /// The view `centre` has of the flight.
    pub(super) fn view_at(&self, flight: &Flight, centre: [u8; 4]) -> Option<View> {
        view_of(flight, &self.source_of(flight.key.gufi, centre))
    }

    /// Whether `unit`, as the flight's record holds it, is one of the facility of `centre`.
    pub(crate) fn own_unit(&self, gufi: u128, centre: [u8; 4], unit: [u8; 8]) -> bool {
        match &self.terminal.facility {
            Some(facility) if facility.code == centre => {
                facility.has_unit(self.source_of(gufi, centre), unit)
            }
            // A unit is named by its center's three letters first.
            _ => unit.starts_with(centre.get(..3).unwrap_or_default()),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::flight::{flight_apply_event, flight_driver_new, FlightDriverConfig};
    use crate::input::{
        EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
    };
    use oa_airspace::model::{PointIx, StrIx, StrTable};
    use oa_airspace::terminal::Terminal as Section;
    use oa_flight::{key_gufi, ST_ACTIVE};

    const OWN: [u8; 4] = *b"C90\0";
    const ZAU: [u8; 4] = *b"ZAU\0";
    const ZID: [u8; 4] = *b"ZID\0";
    const FAR: [u8; 4] = *b"ZOB\0";

    /// C90 under ZAU and ZID, which call it `C90` and `CHI`, serving the airport KAAA (AAA).
    fn model() -> Model {
        let mut model = oa_airspace::model::empty_model(Default::default());
        model.strings = StrTable {
            text: "KAAAAAA".to_owned(),
            offsets: vec![0, 4, 7],
        };
        model.points.ident.push(StrIx::new(0));
        model.points.alt_ident.push(StrIx::new(1));
        let unit = |center: &str, unit: &str| oa_airspace::terminal::Unit {
            center: center.to_owned(),
            unit: unit.to_owned(),
        };
        model.terminal = Some(Section {
            facility: "C90".to_owned(),
            parents: vec!["ZAU".to_owned(), "ZID".to_owned()],
            units: vec![unit("ZAU", "C90"), unit("ZID", "CHI")],
            airports: vec![PointIx::new(0)],
        });
        model
    }

    fn driver() -> FlightDriver {
        let mut driver = flight_driver_new(FlightDriverConfig {
            flight_capacity: 8,
            refusal_log_capacity: 16,
            conflict_log_capacity: 4,
        })
        .unwrap();
        take_from_parents(&mut driver, &model(), OWN);
        driver
    }

    fn apply(d: &mut FlightDriver, gufi: u128, centre: [u8; 4], operation: FlightOperation) {
        let ms = d.last_receipt_ns.map_or(0, |ns| ns / 1_000_000) + 1_000;
        let event = NormalizedEvent {
            source_message_id: None,
            receipt_ns: ms * 1_000_000,
            input_receipt_ns: ms * 1_000_000,
            source_ns: ms * 1_000_000,
            sequence: u64::try_from(ms).unwrap(),
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: gufi,
                aircraft_address: 0,
            },
            centre,
            kind: EventKind::Flight(operation),
        };
        flight_apply_event(d, &event).unwrap();
    }

    fn status(status: u8) -> FlightOperation {
        FlightOperation::StatusFromFeed {
            status,
            plan_id: [0; 12],
        }
    }

    fn offer(to: &[u8; 8]) -> FlightOperation {
        FlightOperation::HandoffFromFeed {
            operation: HandoffOperation::Offer,
            from: *b"ZZZ\x0001\0\0",
            to: *to,
        }
    }

    fn ends(departure: &[u8], arrival: &[u8]) -> FlightOperation {
        FlightOperation::SetIdentity {
            callsign: *b"ABC123\0\0",
            departure: padded(std::str::from_utf8(departure).unwrap()).unwrap(),
            arrival: padded(std::str::from_utf8(arrival).unwrap()).unwrap(),
        }
    }

    /// The center whose view C90 has of the flight.
    fn view(d: &FlightDriver, gufi: u128) -> Option<[u8; 4]> {
        let flight = flight_get(&d.table, &key_gufi(gufi)).unwrap();
        d.view_at(&flight, OWN).map(|view| view.centre)
    }

    // Derivation: flight 1 is held by ZAU alone and is nothing to C90. A ZID handoff naming ZID's
    // code for C90 takes it: ZID holds no view yet, so ZAU's is given, and ZID's once ZID states
    // it. Flight 2 is held by ZOB alone, which is no parent: an offer naming us takes nothing until
    // a parent holds it. ZID's code said by ZAU (flight 3) is another facility's.
    // REQ: OA-FLT-098
    #[test]
    fn a_handoff_that_names_a_unit_of_ours_takes_the_flight_of_a_parent() {
        let mut d = driver();
        apply(&mut d, 1, ZAU, status(ST_ACTIVE));
        assert_eq!(view(&d, 1), None);
        apply(&mut d, 1, ZID, offer(b"CHI\x001E\0\0"));
        assert_eq!(view(&d, 1), Some(ZAU));
        apply(&mut d, 1, ZID, status(ST_ACTIVE));
        assert_eq!(view(&d, 1), Some(ZID));
        apply(&mut d, 2, FAR, status(ST_ACTIVE));
        apply(&mut d, 2, ZAU, offer(b"C90\x001E\0\0"));
        assert_eq!(view(&d, 2), None);
        apply(&mut d, 2, ZAU, status(ST_ACTIVE));
        assert_eq!(view(&d, 2), Some(ZAU));
        apply(&mut d, 3, ZAU, status(ST_ACTIVE));
        apply(&mut d, 3, ZAU, offer(b"CHI\x001E\0\0"));
        assert_eq!(view(&d, 3), None);
        // A handoff message starts a flight not held (OA-FLT-096), and it is ours at once.
        apply(&mut d, 5, ZAU, FlightOperation::TrackedFromFeed);
        apply(&mut d, 5, ZAU, offer(b"C90\x001E\0\0"));
        assert_eq!(view(&d, 5), Some(ZAU));
    }

    // Derivation: an arrival at KAAA and a departure from AAA take a parent's flight, the preferred
    // parent's view first; control by a unit of ours takes one with neither, and prefers the center
    // that said it. A flight of other airports is not taken, nor one only a far center holds.
    // REQ: OA-FLT-098
    #[test]
    fn a_served_airport_or_control_takes_the_flight_of_a_parent() {
        let mut d = driver();
        apply(&mut d, 1, ZID, status(ST_ACTIVE));
        apply(&mut d, 1, ZAU, status(ST_ACTIVE));
        apply(&mut d, 1, ZID, ends(b"KZZZ", b"KAAA"));
        assert_eq!(view(&d, 1), Some(ZAU));
        apply(&mut d, 2, ZID, status(ST_ACTIVE));
        apply(&mut d, 2, ZID, ends(b"AAA", b"KZZZ"));
        assert_eq!(view(&d, 2), Some(ZID));
        apply(&mut d, 3, ZAU, status(ST_ACTIVE));
        apply(&mut d, 3, ZID, status(ST_ACTIVE));
        apply(&mut d, 3, ZID, ends(b"KZZZ", b"KYYY"));
        assert_eq!(view(&d, 3), None);
        let control = FlightOperation::SetOwnerFromFeed {
            unit_code: *b"CHI\0",
            sector_code: *b"1E\0\0",
        };
        apply(&mut d, 3, ZID, control);
        assert_eq!(view(&d, 3), Some(ZID));
        assert!(d.own_unit(3, OWN, *b"CHI\x001E\0\0"));
        assert!(!d.own_unit(3, OWN, *b"C90\x001E\0\0"));
        apply(&mut d, 4, FAR, status(ST_ACTIVE));
        apply(&mut d, 4, FAR, ends(b"KAAA", b"KZZZ"));
        assert_eq!(view(&d, 4), None);
    }

    // Derivation: when the source's plan ends and another parent holds it, that one is taken; with
    // none, the ended view stays. A state read back says the same, and a removed flight's row goes.
    // REQ: OA-FLT-098
    #[test]
    fn a_taken_flight_stays_until_no_parent_holds_it() {
        let mut d = driver();
        apply(&mut d, 1, ZAU, status(ST_ACTIVE));
        apply(&mut d, 1, ZAU, ends(b"KAAA", b"KZZZ"));
        apply(&mut d, 1, ZID, status(ST_ACTIVE));
        assert_eq!(view(&d, 1), Some(ZAU));
        apply(&mut d, 1, ZAU, status(ST_COMPLETED));
        assert_eq!(view(&d, 1), Some(ZID));
        apply(&mut d, 1, ZID, status(ST_COMPLETED));
        assert_eq!(view(&d, 1), Some(ZID));
        let mut enc = Enc::new();
        d.terminal.encode(&mut enc);
        let mut read = Terminal::default();
        read.decode(8, &mut Dec::new(&enc.bytes)).unwrap();
        assert_eq!(read.taken, d.terminal.taken);
        d.terminal.forget(1);
        assert_eq!(view(&d, 1), None);
    }

    // Derivation: a center's session takes no plans from anyone: a lookup for any center is that
    // center's view, and a unit is its by the center's letters.
    // REQ: OA-FLT-098
    #[test]
    fn a_center_session_looks_up_as_before() {
        let mut d = driver();
        d.terminal = Terminal::default();
        take_from_parents(&mut d, &model(), ZAU);
        apply(&mut d, 1, ZAU, offer(b"C90\x001E\0\0"));
        apply(&mut d, 1, ZAU, status(ST_ACTIVE));
        assert!(d.terminal.taken.is_empty());
        assert_eq!(d.source_of(1, ZAU), ZAU);
        assert_eq!(d.source_of(1, ZID), ZID);
        assert!(d.own_unit(1, ZAU, *b"ZAU\x001E\0\0"));
    }
}
