//! What the bridge to the neighbouring facilities needs of the runtime (OA-IFC-023, OA-IFC-034), and
//! our controller's entries to them (OA-IFC-035).

use super::{admit_deferred, Admitted, Passed, RegionalRuntime, Words};
use crate::entry_held::{Landing, Mode, Pass, Record, Sink};
use crate::entry_pending::PendingEntries;
use crate::flight::{flight_record, FlightDriver};
use crate::interfacility::logged::NOT_STARTED;
use crate::interfacility::neighbour_entry::{event, role};
use crate::interfacility::{ControllerNotice, IfcError, NeighbourCommand, Neighbours};
use crate::surveillance;
use crate::{alert_control::AlertControlAudit, commands::HeldCommand};
use oa_ifc::Place;

const NO_CHAIN: &str = "no audit chain for this session; REPORT TO TECHNICIAN";
const FAILED: &str = "session failed; reconstruct before an entry to a neighbour";

/// The bridge to the neighbouring facilities, none in a session with no neighbour.
pub fn regional_neighbours(runtime: &mut RegionalRuntime) -> Option<&mut Neighbours> {
    runtime.neighbours.as_deref_mut()
}

pub(crate) fn start_neighbours(runtime: &mut RegionalRuntime, neighbours: Neighbours) {
    runtime.neighbours = Some(Box::new(neighbours));
}

/// Gives `act` the bridge, the session's flight table and its centre; `None` with no bridge.
pub(crate) fn with_neighbours<T>(
    runtime: &mut RegionalRuntime,
    act: impl FnOnce(&mut Neighbours, &mut FlightDriver, [u8; 4]) -> T,
) -> Option<T> {
    let held = runtime.neighbours.as_deref_mut()?;
    Some(act(held, &mut runtime.flights, runtime.centre))
}

/// Tells the session which neighbours' links are lost (`oa_regional_session::interfacility`), so
/// that the next frame names each in a required status of the presentation and on the track-loss
/// row (OA-DSP-197 to OA-DSP-199). A link that has come back is left out of the list.
pub fn regional_set_peer_links(
    runtime: &mut RegionalRuntime,
    links: &[crate::interfacility::PeerLink],
) {
    let lost = links
        .iter()
        .filter(|link| link.lost)
        .map(|link| link.name)
        .collect();
    surveillance::surveillance_neighbours_mut(&mut runtime.surveillance).lost = lost;
}

/// Gives the frame what the exchange has for the controller (OA-IFC-036).
pub(crate) fn tell_neighbour_notices(runtime: &mut RegionalRuntime, notices: &[ControllerNotice]) {
    surveillance::surveillance_neighbours_mut(&mut runtime.surveillance).tell(notices);
}

/// The callsign of a flight, for an entry to a neighbour about it.
pub(crate) fn regional_callsign(runtime: &RegionalRuntime, gufi: u128) -> Option<[u8; 8]> {
    flight_record(&runtime.flights, &oa_flight::key_gufi(gufi)).map(|flight| flight.callsign)
}

/// Where the frame has the aircraft; none with no reported altitude, which the message must carry.
pub(crate) fn place_of(frame: &surveillance::SurveillanceFrame, address: u32) -> Option<Place> {
    let track = frame.tracks.iter().find(|track| track.address == address)?;
    let known = track.altitude_ft != oa_track::NONE_I32;
    Some(Place {
        lat_udeg: track.lat_e7 / 10,
        lon_udeg: track.lon_e7 / 10,
        level_100ft: u16::try_from(track.altitude_ft.max(0) / 100)
            .ok()
            .filter(|_| known)?,
    })
}

/// An entry of our controller to a neighbour, recorded before it is made: in a session that defers
/// its records it waits for its own, in any other the record is appended here.
pub(crate) fn regional_neighbour_entry(
    runtime: &mut RegionalRuntime,
    command: &NeighbourCommand,
) -> Admitted<u64, String> {
    if runtime.pending_entries.is_none() {
        return Admitted::Done(
            match regional_neighbour_with(runtime, command, Mode::Direct).0 {
                Ok(Pass::Done(sequence)) => Ok(sequence),
                Ok(Pass::Queued) => Err(crate::entry_held::DIRECT_QUEUED.to_owned()),
                Err(reason) => Err(reason),
            },
        );
    }
    let words = Words {
        refuse: &str::to_owned,
        failed: FAILED,
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &HeldCommand::Neighbour(*command),
        None,
        &words,
        &|runtime, mode| regional_neighbour_with(runtime, command, mode),
    )
}

/// The pass of an entry to a neighbour (see [`super::run_held`]): the record goes where `mode` says,
/// and the bridge makes the entry when it is on the chain.
pub(super) fn regional_neighbour_with(
    runtime: &mut RegionalRuntime,
    command: &NeighbourCommand,
    mode: Mode,
) -> Passed<u64, String> {
    if runtime.failed {
        return (Err(FAILED.to_owned()), None);
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return (Err(NO_CHAIN.to_owned()), None);
    };
    let mut pending = runtime.pending_entries.take();
    let out = pass(runtime, command, &mut audit, pending.as_mut(), mode);
    runtime.entry_audit = Some(audit);
    runtime.pending_entries = pending;
    out
}

fn pass(
    runtime: &mut RegionalRuntime,
    command: &NeighbourCommand,
    audit: &mut AlertControlAudit,
    pending: Option<&mut PendingEntries>,
    mode: Mode,
) -> Passed<u64, String> {
    let mut sink = match pending {
        Some(pending) => Sink::new(pending, mode),
        None => Sink::direct(),
    };
    let result = make_entry(runtime, command, audit, &mut sink);
    runtime.entries_unrecorded = runtime.entries_unrecorded.saturating_add(sink.lost());
    (result, sink.take_queued())
}

fn make_entry(
    runtime: &mut RegionalRuntime,
    command: &NeighbourCommand,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<Pass<u64>, String> {
    let role = role(audit, command)?;
    if oa_sealed::in_sealed_window(command.time_ns) {
        return Err("the entry's time is in a sealed window; REPORT TO TECHNICIAN".to_owned());
    }
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let possible = if !sink.skips_clock() && HeldCommand::Neighbour(*command).dated_before(clock) {
        Err(crate::alert_control::BEFORE_CLOCK.to_owned())
    } else {
        let sectors = runtime.sectors.take();
        let positions = crate::positions::Positions::new(&sectors, &None);
        let checked = with_neighbours(runtime, |held, flights, _| {
            held.bridge.check_entry(flights, command, positions)
        });
        runtime.sectors = sectors;
        checked.unwrap_or_else(|| Err(NOT_STARTED.to_owned()))
    };
    let refusal = |reason: &str| event(command, role, Some(reason)).ok();
    if let Err(reason) = possible {
        sink.put(audit, refusal(&reason), Record::Refusal);
        return Err(reason);
    }
    let sequence = match sink.land(audit, event(command, role, None)?, refusal) {
        Landing::Recorded(sequence) => sequence,
        Landing::Waiting => return Ok(Pass::Queued),
        Landing::Refused { reason, .. } => return Err(reason),
        Landing::Failed(error) => {
            return Err(format!(
                "the entry was not recorded: {error:?}; REPORT TO TECHNICIAN"
            ))
        }
        Landing::Queued | Landing::Lost => return Err(crate::entry_held::DIRECT_QUEUED.to_owned()),
    };
    let now_ns = clock.unwrap_or(command.time_ns);
    let made = with_neighbours(runtime, |held, flights, centre| {
        held.bridge.take_entry(now_ns, centre, command, flights)
    });
    if let Err(error) = made.unwrap_or(Err(IfcError::NoNeighbour)) {
        // The record says accepted: the refusal goes behind it.
        let reason = format!("not sent to the neighbour ({error:?}); coordinate by voice");
        sink.put(audit, refusal(&reason), Record::Refusal);
        return Err(reason);
    }
    Ok(Pass::Done(sequence))
}
