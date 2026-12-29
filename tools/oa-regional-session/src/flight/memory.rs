//! What the driver keeps past the flight table: the flights that ended this session, which a
//! message with no plan status never starts again (OA-FLT-096), and the code a plan was assigned
//! before its newest, which an aircraft may still report (OA-FLT-095).

use oa_field_codec::{CodecError, Dec, Enc};
use oa_flight::{Flight, FlightKey, Op, Outcome, ST_ACTIVE};
use oa_flight::{OP_BEACON, OP_CANCEL, OP_COMPLETE, OP_DROP};

use super::FlightDriver;
use crate::input::FlightOperation;
use crate::state_column::{column_decode, column_encode};

/// The most ended flights kept. With the list full no flight is started from a track message.
const ENDED_MAX: usize = 65_536;

/// How long the code before a plan's newest still counts as the plan's.
const EARLIER_CODE_MS: i64 = 60_000;

/// The two lists, each ascending by GUFI. An earlier code is with the time it stops counting.
#[derive(Clone, Debug, Default)]
pub(super) struct Memory {
    ended: Vec<u128>,
    earlier: Vec<(u128, u16, i64)>,
}

impl Memory {
    /// Notes a flight that ended; a key with no GUFI is not kept.
    pub(super) fn end(&mut self, gufi: u128) {
        if gufi == 0 || self.ended.len() >= ENDED_MAX {
            return;
        }
        if let Err(at) = self.ended.binary_search(&gufi) {
            self.ended.insert(at, gufi);
        }
    }

    /// Whether a track message may start the flight: it has not ended, and the list has room.
    pub(super) fn may_start(&self, gufi: u128) -> bool {
        self.ended.len() < ENDED_MAX && self.ended.binary_search(&gufi).is_err()
    }

    fn changed_code(&mut self, gufi: u128, was: u16, now_ms: i64) {
        self.earlier
            .retain(|held| held.2 > now_ms && held.0 != gufi);
        let at = self.earlier.partition_point(|held| held.0 < gufi);
        let until = now_ms.saturating_add(EARLIER_CODE_MS);
        self.earlier.insert(at, (gufi, was, until));
    }

    /// The code the flight was assigned before its newest, when it was changed no longer ago than
    /// [`EARLIER_CODE_MS`]; else 0.
    fn code_before(&self, gufi: u128, now_ms: i64) -> u16 {
        self.earlier
            .binary_search_by_key(&gufi, |held| held.0)
            .ok()
            .and_then(|at| self.earlier.get(at))
            .filter(|held| now_ms < held.2)
            .map_or(0, |held| held.1)
    }

    pub(super) fn encode(&self, enc: &mut Enc) {
        column_encode(enc, &self.ended, |e, gufi| e.u128(gufi));
        column_encode(enc, &self.earlier, |e, (gufi, code, until)| {
            e.u128(gufi);
            e.u16(code);
            e.i64(until);
        });
    }

    pub(super) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        column_decode(dec, &mut self.ended, 0..=ENDED_MAX, "ended", Dec::u128)?;
        let held = 0..=ENDED_MAX;
        column_decode(dec, &mut self.earlier, held, "earlier codes", |d| {
            Ok((d.u128()?, d.u16()?, d.i64()?))
        })
    }
}

/// The code `gufi` had before its newest, while it still counts; else 0.
pub(super) fn code_before(driver: &FlightDriver, gufi: u128, now_ms: i64) -> u16 {
    driver.memory.code_before(gufi, now_ms)
}

/// A track or handoff message with no plan status (OA-FLT-096) as what it does: the start of an
/// active flight for one not held that may start, else only that the source still reports the
/// flight. Any other operation is itself.
pub(super) fn tracked(
    driver: &FlightDriver,
    existing: Option<&Flight>,
    key: &FlightKey,
    operation: FlightOperation,
) -> FlightOperation {
    if operation != FlightOperation::TrackedFromFeed {
        operation
    } else if existing.is_none() && driver.memory.may_start(key.gufi) {
        FlightOperation::StatusFromFeed {
            status: ST_ACTIVE,
            plan_id: [0; 12],
        }
    } else {
        FlightOperation::Live
    }
}

/// Keeps what the operation says for later: a flight it ends, whether or not the table held it, and
/// the code an assignment replaced.
pub(super) fn note(driver: &mut FlightDriver, before: Option<&Flight>, op: &Op, outcome: Outcome) {
    if matches!(op.kind, OP_COMPLETE | OP_CANCEL | OP_DROP) {
        driver.memory.end(op.key.gufi);
    }
    let replaced = before.map_or(0, |flight| flight.beacon);
    if op.kind == OP_BEACON && outcome == Outcome::Applied && replaced != 0 {
        driver
            .memory
            .changed_code(op.key.gufi, replaced, op.seen_ms);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::flight::{flight_apply_event, flight_driver_new, plan_gufi, FlightDriverConfig};
    use crate::input::{EventKind, HandoffOperation, Identity, NormalizedEvent, SourceKind};
    use oa_flight::{
        flight_get, flight_is_live, flights_len, key_gufi, HO_ACCEPTED, HO_OFFERED, ST_COMPLETED,
    };

    fn driver() -> FlightDriver {
        flight_driver_new(FlightDriverConfig {
            flight_capacity: 4,
            refusal_log_capacity: 16,
            conflict_log_capacity: 4,
        })
        .unwrap()
    }

    fn apply(driver: &mut FlightDriver, gufi: u128, ms: i64, operation: FlightOperation) {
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
            centre: *b"ZAU1",
            kind: EventKind::Flight(operation),
        };
        flight_apply_event(driver, &event).unwrap();
    }

    fn status(status: u8) -> FlightOperation {
        FlightOperation::StatusFromFeed {
            status,
            plan_id: [0; 12],
        }
    }

    // Derivation: flight 1 is not held, so its track message starts it, and a second one only says
    // it is still reported. Flight 2 is completed by a status before the table ever held it, and
    // flight 1 once it is held: neither starts again. A state read back says the same.
    // REQ: OA-FLT-096
    #[test]
    fn a_track_message_starts_a_flight_not_held_and_never_one_that_ended() {
        let mut d = driver();
        apply(&mut d, 1, 1_000, FlightOperation::TrackedFromFeed);
        assert!(flight_get(&d.table, &key_gufi(1)).is_some_and(|f| flight_is_live(&f)));
        apply(&mut d, 1, 2_000, FlightOperation::TrackedFromFeed);
        assert_eq!(flights_len(&d.table), 1);
        apply(&mut d, 2, 3_000, status(ST_COMPLETED));
        apply(&mut d, 2, 4_000, FlightOperation::TrackedFromFeed);
        assert_eq!(flights_len(&d.table), 1);
        assert_eq!(plan_gufi(&d, 1), None);
        apply(&mut d, 1, 5_000, status(ST_COMPLETED));
        apply(&mut d, 1, 6_000, FlightOperation::TrackedFromFeed);
        assert!(flight_get(&d.table, &key_gufi(1)).is_some_and(|f| !flight_is_live(&f)));
        let mut enc = Enc::new();
        d.memory.encode(&mut enc);
        let mut read = Memory::default();
        read.decode(&mut Dec::new(&enc.bytes)).unwrap();
        assert!(!read.may_start(1) && !read.may_start(2) && read.may_start(3));
    }

    // Derivation: the offer of flight 1 and the acceptance of flight 2 come before anything else of
    // them, each behind the start its row makes. Flight 1 holds the offer; flight 2 is accepted by
    // the unit named. Flight 3 ended before it was held: its handoff message starts nothing.
    // REQ: OA-FLT-096
    #[test]
    fn a_handoff_is_recorded_on_the_flight_its_message_starts() {
        let unit = *b"ZYY\x001E\0\0";
        let handoff = |operation| FlightOperation::HandoffFromFeed {
            operation,
            from: [0; 8],
            to: unit,
        };
        let mut d = driver();
        apply(&mut d, 3, 500, status(ST_COMPLETED));
        for (gufi, step) in [
            (1u128, HandoffOperation::Offer),
            (2, HandoffOperation::Accept),
            (3, HandoffOperation::Offer),
        ] {
            let ms = i64::try_from(gufi).unwrap() * 1_000;
            apply(&mut d, gufi, ms, FlightOperation::TrackedFromFeed);
            apply(&mut d, gufi, ms + 1, handoff(step));
        }
        let held = |gufi| flight_get(&d.table, &key_gufi(gufi)).unwrap();
        assert_eq!((held(1).ho_state, held(1).ho_to), (HO_OFFERED, unit));
        assert_eq!(
            (held(2).ho_state, held(2).ho_accepted_by),
            (HO_ACCEPTED, unit)
        );
        assert_eq!(flights_len(&d.table), 2);
    }
}
