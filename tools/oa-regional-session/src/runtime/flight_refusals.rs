//! The flights the session did not take because its flight table or key ledger was full, and the
//! standing notice of them (OA-REG-146).

use super::{event_flight_key, RegionalRuntime};
use crate::flight;
use crate::input::NormalizedEvent;
use crate::state_column::{column_decode, column_encode};
use crate::surveillance::SECOND_NS;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode, FlightKey};

/// How long a refused flight is counted after it was last refused.
const COUNTED_NS: i64 = 600 * SECOND_NS;
/// The different flights the count can tell apart; past them the notice says `OVER 1024`.
pub(super) const LISTED: usize = 1_024;
/// The end of the notice, after the number of flights.
pub(super) const NOT_TAKEN: &str =
    " FLIGHTS NOT TAKEN - NO FLIGHT DATA FOR THEM - REPORT TO TECHNICIAN";
/// The notice when more flights were refused than are listed.
pub(super) const OVER_LISTED: &str = "FLIGHT TABLE FULL OVER 1024 FLIGHTS NOT TAKEN - NO FLIGHT DATA FOR THEM - REPORT TO TECHNICIAN";

#[derive(Clone, Copy)]
pub(super) struct Refused {
    key: FlightKey,
    at_ns: i64,
}

fn order(key: &FlightKey) -> (u8, u128, [u8; 8], [u8; 12], [u8; 12]) {
    (key.kind, key.gufi, key.callsign, key.dep, key.arr)
}

pub(super) struct FlightsNotTaken {
    /// The most recently refused flights, sorted by key; room for [`LISTED`] from the start.
    pub(super) listed: Vec<Refused>,
    /// Until when more flights have been refused than are listed: one that gave up its place
    /// counts this long.
    over_until_ns: i64,
    /// The session has shown the notice.
    told: bool,
}

impl FlightsNotTaken {
    pub(super) fn new() -> Self {
        Self {
            listed: Vec::with_capacity(LISTED),
            over_until_ns: i64::MIN,
            told: false,
        }
    }

    pub(super) fn checkpoint_clone(&self) -> Result<Self, String> {
        Ok(Self {
            listed: crate::checkpoint::clone_vec(&self.listed, self.listed.capacity())?,
            over_until_ns: self.over_until_ns,
            told: self.told,
        })
    }

    pub(super) fn encode(&self, enc: &mut Enc) {
        let Self {
            listed,
            over_until_ns,
            told,
        } = self;
        column_encode(enc, listed, |enc, Refused { key, at_ns }| {
            flight_key_encode(&key, enc);
            enc.i64(at_ns);
        });
        enc.i64(*over_until_ns);
        enc.bool(*told);
    }

    /// Reads what [`Self::encode`] wrote; a list that is not in the order its search reads is refused.
    pub(super) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        column_decode(
            dec,
            &mut self.listed,
            0..=LISTED,
            "flights_not_taken",
            |dec| {
                let key = flight_key_decode(dec)?;
                let at_ns = dec.i64()?;
                Ok(Refused { key, at_ns })
            },
        )?;
        let ordered = self
            .listed
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if order(&a.key) < order(&b.key)));
        refuse_unless(ordered, "flights_not_taken")?;
        self.over_until_ns = dec.i64()?;
        self.told = dec.bool()?;
        Ok(())
    }

    fn find(&self, key: &FlightKey) -> Result<usize, usize> {
        self.listed
            .binary_search_by_key(&order(key), |refused| order(&refused.key))
    }

    /// `event` was refused for want of room.
    pub(super) fn refused(&mut self, event: &NormalizedEvent) {
        if let Some(key) = event_flight_key(event) {
            self.refused_key(key, event.receipt_ns);
        }
    }

    #[cfg(test)]
    pub(super) fn holds(&self, gufi: u128) -> bool {
        self.listed.iter().any(|refused| refused.key.gufi == gufi)
    }

    /// The flight of `key` is not held for want of room, from `at_ns`.
    pub(super) fn refused_key(&mut self, key: FlightKey, at_ns: i64) {
        let mut place = match self.find(&key) {
            Ok(index) => {
                if let Some(refused) = self.listed.get_mut(index) {
                    refused.at_ns = at_ns;
                }
                return;
            }
            Err(place) => place,
        };
        if self.listed.len() >= LISTED {
            // The one refused longest ago gives up its place.
            let oldest = self
                .listed
                .iter()
                .enumerate()
                .min_by_key(|(_, refused)| refused.at_ns)
                .map(|(index, refused)| (index, refused.at_ns));
            let Some((index, its_at_ns)) = oldest else {
                return;
            };
            self.over_until_ns = self.over_until_ns.max(its_at_ns.saturating_add(COUNTED_NS));
            self.listed.remove(index);
            if index < place {
                place -= 1;
            }
        }
        self.listed.insert(place, Refused { key, at_ns });
    }

    /// The flight of `key` has been taken after all.
    pub(super) fn taken(&mut self, key: &FlightKey) {
        if let Ok(index) = self.find(key) {
            self.listed.remove(index);
        }
    }

    /// The notice at `now_ns`; `full` says the table or the ledger has no room.
    fn notice(&mut self, now_ns: i64, full: bool) -> Option<String> {
        self.listed
            .retain(|refused| now_ns.saturating_sub(refused.at_ns) < COUNTED_NS);
        if !full || self.listed.is_empty() {
            return None;
        }
        self.told = true;
        Some(if now_ns < self.over_until_ns {
            OVER_LISTED.to_owned()
        } else {
            format!("FLIGHT TABLE FULL {}{NOT_TAKEN}", self.listed.len())
        })
    }
}

/// The notice of this cutoff, `None` once there is room or ten minutes have passed with no refusal.
pub(super) fn cutoff_notice(runtime: &mut RegionalRuntime, now_ns: i64) -> Option<String> {
    let full = runtime.known_flights.len() >= runtime.profile.max_flights
        || flight::flight_driver_len(&runtime.flights)
            >= flight::flight_driver_capacity(&runtime.flights);
    let not_taken = runtime.flights_not_taken.notice(now_ns, full);
    not_taken.or_else(|| super::rules::other_centre_notice(runtime))
}

/// Whether the plan join or a full block made the frame differ from what the rules before 10 drew
/// (OA-REG-136).
pub(crate) fn regional_join_differs_before_10(runtime: &RegionalRuntime) -> bool {
    let buffers = runtime.frame_buffers.as_ref();
    buffers.is_some_and(|buffers| buffers.join.differs_before_10())
}

/// Whether a code join was not confirmed for the callsign its track says (OA-FLT-093).
pub(crate) fn regional_code_name_vetoed(runtime: &RegionalRuntime) -> bool {
    let buffers = runtime.frame_buffers.as_ref();
    buffers.is_some_and(|buffers| buffers.join.name_vetoed())
}

/// Whether an unconfirmed code join was of a track saying another flight's callsign (OA-FLT-097).
pub(crate) fn regional_code_offer_withheld(runtime: &RegionalRuntime) -> bool {
    let buffers = runtime.frame_buffers.as_ref();
    buffers.is_some_and(|buffers| buffers.join.offer_withheld())
}

/// Whether the session has shown the notice.
pub(crate) fn regional_flights_not_taken_told(runtime: &RegionalRuntime) -> bool {
    runtime.flights_not_taken.told
}

#[cfg(test)]
#[path = "flight_refusals_tests.rs"]
mod tests;
