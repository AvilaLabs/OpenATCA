//! The runtime's flight data as bytes (OA-REG-152): the flight driver, the route store, the counts
//! of the NAS route texts, and what the runtime itself keeps of flights and of controller entries
//! (`entry_state`). A session that holds data of a kind not written yet is refused by its name, so
//! that nothing is left out in silence.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode};

use super::RegionalRuntime;
use crate::flight::state::{flight_driver_decode, flight_driver_encode};
use crate::route::state::{
    nas_counts_decode, nas_counts_encode, route_store_decode, route_store_encode,
};
use crate::state_column::{column_decode, column_encode};
use entry_state::{entry_state_decode, entry_state_encode, waiting_encode};
use other_state::{other_state_bytes, other_state_decode};
use plan_state::{plan_state_bytes, plan_state_decode};

#[path = "entry_state.rs"]
pub(in crate::runtime) mod entry_state;
#[path = "other_state.rs"]
mod other_state;
#[path = "plan_state.rs"]
mod plan_state;

#[derive(Clone, Copy)]
pub(super) struct KnownFlight {
    pub(super) key: oa_flight::FlightKey,
    pub(super) last_consumed_receipt_ns: Option<i64>,
}

/// The flight the ownership line follows: its gufi, the identity the data block shows it by, and
/// the frame at which it was first found gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OwnershipFlight {
    pub(super) gufi: u128,
    pub(super) ident: [u8; 8],
    pub(super) gone_in_frame: Option<u64>,
}

/// A refused-as-stale offer: the flight it named and the unit it offered to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StaleOffer {
    pub(super) gufi: u128,
    pub(super) to: [u8; 8],
}

fn known_encode(known: KnownFlight, enc: &mut Enc) {
    let KnownFlight {
        key,
        last_consumed_receipt_ns,
    } = known;
    flight_key_encode(&key, enc);
    enc.bool(last_consumed_receipt_ns.is_some());
    enc.i64(last_consumed_receipt_ns.unwrap_or(0));
}

fn known_decode(dec: &mut Dec<'_>) -> Result<KnownFlight, CodecError> {
    let key = flight_key_decode(dec)?;
    let consumed = dec.bool()?;
    let receipt_ns = dec.i64()?;
    Ok(KnownFlight {
        key,
        last_consumed_receipt_ns: consumed.then_some(receipt_ns),
    })
}

/// The order the ledger is kept in, the one its search reads.
fn ledger_order(known: &KnownFlight) -> (u8, u128, [u8; 8], [u8; 12], [u8; 12]) {
    let key = known.key;
    (key.kind, key.gufi, key.callsign, key.dep, key.arr)
}

/// Appends the flight data of `runtime`. `Err` names what the session has that is not written yet,
/// and then nothing is appended.
pub(crate) fn flight_state_encode(
    runtime: &RegionalRuntime,
    enc: &mut Enc,
) -> Result<(), &'static str> {
    let RegionalRuntime {
        flights,
        routes,
        nas_routes,
        nam_flights,
        centre,
        frame_sequence,
        // Controller entries: `entry_state`.
        pending_entries: _,
        signin: _,
        interaction: _,
        views: _,
        observed: _,
        entries_unrecorded: _,
        entries_acknowledged: _,
        selected_mode: _,
        last_automation: _,
        entry_stamp: _,
        // The bridge's part ([`crate::interfacility::state`]).
        neighbours: _,
        // `plan_state`.
        holds: _,
        // A part of its own ([`crate::meter`]).
        meter: _,
        sectors: _,
        code_bank_sha256,
        next_generation,
        profile,
        known_flights,
        flights_not_taken,
        nameless,
        stale_offer,
        ownership_flight,
        // `other_state`; the probe's legs are what it writes of the workspace.
        session: _,
        failed: _,
        quarantine_queue: _,
        log_stopped: _,
        log_on_disk: _,
        log_behind: _,
        host_faults: _,
        console_text: _,
        probe_pairs_not_evaluated: _,
        phase_candidate_totals: _,
        last_cutoff_audit: _,
        over_budget_refusals: _,
        rejected_rows: _,
        rejected_rows_unlisted: _,
        pending_row_first: _,
        pending_row_count: _,
        probe_workspace: _,
        // Given to the run again: the adaptation, its files and the settings.
        model: _,
        adaptation_sha256: _,
        issued_manifest_sha256: _,
        package_approval: _,
        session_namespace: _,
        entry_rule: _,
        sua_sha256: _,
        terrain_volumes_sha256: _,
        sua_volumes: _,
        sua_not_loaded: _,
        cutoff_budget: _,
        unaudited_entries_ok: _,
        // The tracker's and the surveillance's parts (OA-REG-150, OA-REG-155), the last written
        // with the last frame of `crda`, a runway pairing.
        surveillance: _,
        crda: _,
        // The alert nets' part (OA-REG-153).
        mci: _,
        wake: _,
        final_monitor: _,
        final_monitor_display: _,
        // The state file's, a later piece: the entry chain's position, as the quarantine queue's
        // release chain's is.
        entry_audit: _,
        // The presentation's part (OA-REG-154).
        presentation: _,
        // The next cutoff's `regional_step` empties or fills these before it reads them. What an
        // entry reads of them until then is the state file's part ([`super::read_frame`]).
        frame_buffers: _,
        cutoff_events: _,
        spare_frame: _,
        #[cfg(test)]
            test_fail_view_build: _,
    } = runtime;
    if !nam_flights.holds_nothing() {
        return Err("NAM peer session");
    }
    let waiting = waiting_encode(runtime)?;
    let plans = plan_state_bytes(runtime)?;
    let other = other_state_bytes(runtime)?;
    enc.raw(centre);
    enc.usize(profile.max_flights);
    enc.bool(code_bank_sha256.is_some());
    enc.raw(&code_bank_sha256.unwrap_or([0; 32]));
    flight_driver_encode(flights, enc);
    route_store_encode(routes, enc);
    nas_counts_encode(nas_routes, enc);
    column_encode(enc, known_flights, |e, k| known_encode(k, e));
    flights_not_taken.encode(enc);
    nameless.encode(enc);
    enc.u32(*next_generation);
    enc.u64(*frame_sequence);
    enc.bool(stale_offer.is_some());
    if let Some(StaleOffer { gufi, to }) = stale_offer {
        enc.u128(*gufi);
        enc.raw(to);
    }
    enc.bool(ownership_flight.is_some());
    if let Some(followed) = ownership_flight {
        let OwnershipFlight {
            gufi,
            ident,
            gone_in_frame,
        } = followed;
        enc.u128(*gufi);
        enc.raw(ident);
        enc.bool(gone_in_frame.is_some());
        enc.u64(gone_in_frame.unwrap_or(0));
    }
    entry_state_encode(runtime, waiting, enc);
    enc.raw(&plans.bytes);
    enc.raw(&other.bytes);
    Ok(())
}

/// Reads into `runtime`, new for the run's configuration, what [`flight_state_encode`] wrote.
/// After a refusal the runtime is not to be used.
pub(crate) fn flight_state_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let centre = dec.arr()?;
    refuse_unless(
        super::rules::take_centre_of_state(runtime, centre),
        "centre",
    )?;
    refuse_unless(dec.usize()? == runtime.profile.max_flights, "config")?;
    let banked = dec.bool()?;
    let digest: [u8; 32] = dec.arr()?;
    refuse_unless(
        banked.then_some(digest) == runtime.code_bank_sha256,
        "code_bank",
    )?;
    flight_driver_decode(&mut runtime.flights, dec)?;
    route_store_decode(&mut runtime.routes, dec)?;
    nas_counts_decode(&mut runtime.nas_routes, dec)?;
    let known = 0..=runtime.profile.max_flights;
    column_decode(
        dec,
        &mut runtime.known_flights,
        known,
        "known_flights",
        known_decode,
    )?;
    let ordered = runtime
        .known_flights
        .windows(2)
        .all(|pair| matches!(pair, [a, b] if ledger_order(a) < ledger_order(b)));
    refuse_unless(ordered, "known_flights")?;
    runtime.flights_not_taken.decode(dec)?;
    runtime.nameless.decode(dec)?;
    runtime.next_generation = dec.u32()?;
    runtime.frame_sequence = dec.u64()?;
    runtime.stale_offer = if dec.bool()? {
        Some(StaleOffer {
            gufi: dec.u128()?,
            to: dec.arr()?,
        })
    } else {
        None
    };
    runtime.ownership_flight = if dec.bool()? {
        let gufi = dec.u128()?;
        let ident = dec.arr()?;
        let gone = dec.bool()?;
        let frame = dec.u64()?;
        Some(OwnershipFlight {
            gufi,
            ident,
            gone_in_frame: gone.then_some(frame),
        })
    } else {
        None
    };
    entry_state_decode(runtime, dec)?;
    plan_state_decode(runtime, dec)?;
    other_state_decode(runtime, dec)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
