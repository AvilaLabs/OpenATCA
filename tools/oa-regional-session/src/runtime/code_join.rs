//! The check of a code join at a cutoff: where the plan expects the track (OA-FLT-084), and the
//! callsign the track says (OA-FLT-093).

use oa_field_codec::{CodecError, Dec, Enc};

use super::{
    conformance_levels, flight, flight_message_is_fresh, known_flight_receipt, KnownFlight,
    RouteStore, SharedFlightView,
};

/// The tracks that hold no callsign and since when, by address (OA-FLT-093). A track is left out
/// of the next cutoff's list once it holds one or is gone, so it waits anew when its name is taken
/// from it or it begins again.
pub(super) struct Nameless {
    held: Vec<(u32, i64)>,
    next: Vec<(u32, i64)>,
}

impl Nameless {
    /// Room for `max_tracks` tracks, taken once.
    pub(super) fn new(max_tracks: usize) -> Self {
        Self {
            held: Vec::with_capacity(max_tracks),
            next: Vec::with_capacity(max_tracks),
        }
    }

    /// Notes the track of `address` at the cutoff `now_ns`: how long it has held no callsign, or
    /// none when it holds one.
    pub(super) fn see(&mut self, address: u32, named: bool, now_ns: i64) -> Option<i64> {
        if named {
            return None;
        }
        let since = match self.held.binary_search_by_key(&address, |row| row.0) {
            Ok(at) => self.held.get(at).map_or(now_ns, |row| row.1),
            Err(_) => now_ns,
        };
        self.next.push((address, since));
        Some(now_ns.saturating_sub(since))
    }

    /// Ends the cutoff: what it noted is what the next one reads.
    pub(super) fn finish(&mut self) {
        self.next.sort_unstable();
        std::mem::swap(&mut self.held, &mut self.next);
        self.next.clear();
    }

    /// The two lists it holds room for, by the name the memory account gives each.
    pub(super) fn lists(&self) -> [(&'static str, &Vec<(u32, i64)>); 2] {
        [
            ("runtime.nameless", &self.held),
            ("runtime.nameless_next", &self.next),
        ]
    }

    pub(super) fn encode(&self, enc: &mut Enc) {
        crate::state_column::column_encode(enc, &self.held, |e, (address, since)| {
            e.u32(address);
            e.i64(since);
        });
    }

    pub(super) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let room = 0..=self.held.capacity();
        crate::state_column::column_decode(dec, &mut self.held, room, "nameless", |d| {
            Ok((d.u32()?, d.i64()?))
        })
    }
}

impl Clone for Nameless {
    /// A copy with the same room, so that a cutoff of it allocates nothing either.
    fn clone(&self) -> Self {
        let mut copy = Self::new(self.held.capacity());
        copy.held.extend_from_slice(&self.held);
        copy
    }
}

/// What the position check of a code join reads of the session at one cutoff (OA-FLT-084).
pub(super) struct CodePlans<'a> {
    pub(super) driver: &'a flight::FlightDriver,
    pub(super) routes: &'a RouteStore,
    pub(super) airports: &'a crate::plan_confirm::AirportIndex,
    pub(super) centre: [u8; 4],
    pub(super) cutoff_ms: i64,
    pub(super) known: &'a [KnownFlight],
    pub(super) now_ns: i64,
    pub(super) drop_after_ns: i64,
    /// A run that tallies: note where an agreeing join outside the corridor stood.
    pub(super) diagnose: bool,
    pub(super) join: &'a crate::plan_join::PlanJoin,
}

/// The position check of the code join (or refused pick) of the track, if it has one: the plan's
/// view and the route it is checked against are the ones an address join would draw and judge, and
/// the plan is as fresh as an address join's must be. Records what it found; gives the plan's view
/// only for a confirmed join (never for a refused pick, which is measured and nothing else).
pub(super) fn check_code_join(
    confirm: &mut crate::plan_confirm::CodeConfirm,
    src: &CodePlans<'_>,
    observed: &crate::surveillance::ObservedTrack,
    said: Option<[u8; 8]>,
    nameless_ns: Option<i64>,
) -> Option<SharedFlightView> {
    use crate::callsign::other_flight;
    use crate::plan_confirm::{judge, Expect, Judged, Outcome, Seen, NAME_WAIT_NS};
    let (at, row) = confirm.find(observed.address)?;
    let unjudged = |outcome| Judged {
        outcome,
        route_m: None,
    };
    let Some(view) =
        flight::view_at_slot(src.driver, row.slot, row.gufi, src.centre, src.cutoff_ms)
    else {
        confirm.record(at, unjudged(Outcome::NotFlying));
        return None;
    };
    let fresh = known_flight_receipt(src.known, &view)
        .ok()
        .flatten()
        .is_some_and(|last| flight_message_is_fresh(Some(last), src.now_ns, src.drop_after_ns))
        && flight::flight_view_as_of(&view, src.cutoff_ms).is_ok();
    if !fresh {
        confirm.record(at, unjudged(Outcome::NotFresh));
        return None;
    }
    let mut scratch = confirm.take_scratch();
    let version =
        match crate::route_conform::lookup_route(src.routes, &view, src.cutoff_ms, &mut scratch) {
            crate::route_conform::RouteAssoc::Route { version } => Some(version),
            _ => None,
        };
    let resolved = version.is_some();
    let mut judged = judge(
        Seen {
            lat_e7: observed.lat_e7,
            lon_e7: observed.lon_e7,
            altitude_ft: observed.altitude_ft,
            rate_fpm: observed.vertical_rate_fpm,
        },
        &Expect {
            route: resolved.then_some(scratch.as_slice()),
            departure: src.airports.find(&view.departure),
            arrival: src.airports.find(&view.arrival),
            state: view.plan_state,
            levels: conformance_levels(&view),
        },
    );
    if let (true, true, Some(version), Outcome::Outside) =
        (src.diagnose, row.agrees, version, judged.outcome)
    {
        let e7 = |p: &oa_route_conform::LatLon| {
            (
                (p.lat() * 1e7).round() as i32,
                (p.lon() * 1e7).round() as i32,
            )
        };
        let near = oa_geo::LatLon::new(
            f64::from(observed.lat_e7) / 1e7,
            f64::from(observed.lon_e7) / 1e7,
        )
        .ok()
        .and_then(|at| oa_route_conform::nearest_on_route(&oa_geo::wgs84(), &scratch, at));
        if let (Some(near), Some(first), Some(last)) = (near, scratch.first(), scratch.last()) {
            confirm.record_far(
                at,
                crate::plan_confirm::FarNote {
                    points: u16::try_from(scratch.len()).unwrap_or(u16::MAX),
                    version,
                    first: e7(first),
                    last: e7(last),
                    track: (observed.lat_e7, observed.lon_e7),
                    altitude_ft: observed.altitude_ft,
                    place: match near.place {
                        oa_route_conform::Place::BeforeStart => 0,
                        oa_route_conform::Place::Along => 1,
                        oa_route_conform::Place::PastEnd => 2,
                    },
                    candidate: u16::try_from(near.candidate).unwrap_or(u16::MAX),
                    distance_m: judged.route_m.unwrap_or(0),
                },
            );
        }
    }
    confirm.put_scratch(scratch);
    // The name the aircraft says of itself vetoes what its place confirms, and a track that has
    // said none is waited for (OA-FLT-093).
    if judged.outcome.confirmed() {
        let veto = if said.is_some_and(|name| other_flight(&view.callsign, &name)) {
            Some(Outcome::OtherName)
        } else {
            nameless_ns
                .is_some_and(|quiet| quiet < NAME_WAIT_NS)
                .then_some(Outcome::NoNameYet)
        };
        if let Some(outcome) = veto {
            judged.outcome = outcome;
            src.join.note_name_veto();
        }
    }
    if !judged.outcome.confirmed() && said.is_some_and(|name| other_flight(&view.callsign, &name)) {
        src.join.note_offer_withheld();
    }
    confirm.record(at, judged);
    (judged.outcome.confirmed() && !row.pick).then_some(view)
}
