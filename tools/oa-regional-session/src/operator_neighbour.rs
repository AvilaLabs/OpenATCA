//! The neighbouring facility a scripted or a training session may be given (`--simulated-neighbour`,
//! OA-IFC-034): the simulated neighbour of `oa_ifc::sim`, behind the session's edge. A session
//! without the option has none of this.

use super::*;
use crate::interfacility::neighbour_entry::label;
use crate::interfacility::{Edge, Facility, NeighbourAction, NeighbourCommand, NeighbourInput};
use crate::runtime::{place_of, regional_callsign, regional_neighbours};
use oa_ifc::sim::{Sim, SimConfig};
use oa_ifc::WIRE_MAX;

const FORM: &str =
    "--simulated-neighbour is OURS=CODE,THEIRS=CODE, as KZMP=ZMP,KZDC=ZDC; correct it and start again";
const NEEDS_LOG: &str =
    "--simulated-neighbour needs --input-log: a frame goes out only once its record is on disk";
const NBR_NO_ACTOR: &str = "NBR requires an ACTOR; enter ACTOR 1 or ACTOR 2";
const NBR_NO_FLIGHT: &str =
    "NBR requires a selected flight that is current; SELECT the flight again";
const NOT_AT_A_DISPLAY: &str =
    "--simulated-neighbour is for a script or a training session: its traffic is not real; leave it out";
/// The steps the simulated neighbour takes in a cutoff, and the time between them.
const STEPS: i64 = 10;
const STEP_MS: i64 = 100;

/// Refuses the option where a live picture would show what the simulated neighbour says, and
/// where no log would hold what it sent.
pub(super) fn admit(options: &ConsoleOptions) -> Result<(), String> {
    let Some(text) = options.simulated_neighbour.as_deref() else {
        return Ok(());
    };
    facilities(text)?;
    match &options.mode {
        ConsoleMode::Replay { .. } => {
            Err("--replay-log takes the neighbour from the log, not --simulated-neighbour; leave it out".into())
        }
        ConsoleMode::Device { .. } if options.training.is_none() => Err(NOT_AT_A_DISPLAY.into()),
        ConsoleMode::Script(_) if options.input_log.is_none() => Err(NEEDS_LOG.into()),
        _ => Ok(()),
    }
}

/// Ours and the neighbour's, from the option's text.
fn facilities(text: &str) -> Result<(Facility, Facility), String> {
    let one = |part: &str, positions: &[&str]| -> Result<Facility, String> {
        let (name, code) = part.split_once('=').ok_or(FORM)?;
        let name = <[u8; 4]>::try_from(name.as_bytes()).map_err(|_| FORM)?;
        let codes: Vec<&str> = positions.iter().copied().chain([code]).collect();
        Facility::new(name, &codes).map_err(|error| format!("{FORM} ({error:?})"))
    };
    let (ours, theirs) = text.split_once(',').ok_or(FORM)?;
    // The flights of our own positions are our facility's: the first four characters of their units.
    let positions = crate::commands::UNITS[0].get(..4).unwrap_or(&[]);
    let positions = std::str::from_utf8(positions).map_err(|_| FORM)?;
    Ok((one(ours, &[positions])?, one(theirs, &[])?))
}

/// The simulated neighbour of a session, and the edge it is behind.
// A7.2: cold struct, size guard waived; one per session.
pub(super) struct NeighbourAtEdge {
    edge: Edge,
    sim: Sim,
    /// The time the neighbour has come to; none before the first cutoff.
    sim_ms: Option<i64>,
}

impl SessionRunner {
    /// Configures the neighbour of `option` in the session, before its first cutoff.
    pub(super) fn start_neighbour(&mut self, option: Option<&str>) -> Result<(), String> {
        let Some(text) = option else {
            return Ok(());
        };
        if self.log.is_none() {
            return Err(NEEDS_LOG.into());
        }
        let (own, theirs) = facilities(text)?;
        // The second of the start: no earlier start of this facility has had the number.
        let second = clock_stamp(self.wall_start)?.wall_ms / 1_000;
        let session = u32::try_from(second).map_err(|_| "the clock is out of range")?;
        let sim = Sim::new(SimConfig::normal(), theirs.name(), own.name());
        self.strict(&LogInput::Neighbour(NeighbourInput::Start {
            session,
            own,
            neighbours: vec![theirs],
        }))?;
        self.neighbour = Some(Box::new(NeighbourAtEdge {
            edge: Edge::new(1),
            sim,
            sim_ms: None,
        }));
        Ok(())
    }

    /// An entry to a neighbour about the selected flight, by the position the console acts for. It
    /// is recorded before it is made, and the row says RECORDING till then (OA-IFC-035).
    pub(super) fn neighbour_action(
        &mut self,
        action: NeighbourAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some(unit) = self.actor else {
            return self.refusal(ordinal, NBR_NO_ACTOR);
        };
        let (address, gufi) = match self.selected_aircraft() {
            Ok(found) => found,
            Err(_) => return self.refusal(ordinal, NBR_NO_FLIGHT),
        };
        let Some(frame) = &self.current_frame else {
            return self.refusal(ordinal, NBR_NO_FLIGHT);
        };
        let at = place_of(&frame.surveillance, address).filter(|_| action.op.has_place());
        let command = NeighbourCommand {
            principal: u64::from(unit),
            time_ns: frame.surveillance.time_ns,
            peer: action.peer,
            op: action.op,
            gufi,
            callsign: regional_callsign(&self.runtime, gufi).unwrap_or([0; 8]),
            at,
        };
        let input = LogInput::Neighbour(NeighbourInput::Entry(command));
        let label = label(&command);
        let line = match self.input(&input)?.outcome {
            Outcome::Neighbour(Ok(sequence)) => format!("{label} SENT AUDIT {sequence}"),
            Outcome::Neighbour(Err(reason)) => return self.refusal(ordinal, &reason),
            Outcome::EntryWaiting(ticket) => self.waiting_row(ticket, ordinal, "NBR", &label),
            _ => return self.refusal(ordinal, "NBR REFUSED: unexpected evidence"),
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "NBR\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// After the step of a cutoff: what is on disk goes to the neighbour, what it has
    /// sent is taken, and the bridge is given the time.
    pub(super) fn exchange(&mut self) -> Result<(), String> {
        let Some(now_ns) = crate::runtime::regional_clock_ns(&self.runtime) else {
            return Ok(());
        };
        let Some(mut held) = self.neighbour.take() else {
            return Ok(());
        };
        let done = self.exchange_with(&mut held, now_ns);
        self.neighbour = Some(held);
        done
    }

    fn exchange_with(&mut self, held: &mut NeighbourAtEdge, now_ns: i64) -> Result<(), String> {
        let now_ms = now_ns / 1_000_000;
        let mut inputs = Vec::new();
        let from_ms = match held.sim_ms.replace(now_ms) {
            Some(before) => before,
            None => {
                held.sim.start(now_ms);
                inputs.push(NeighbourInput::Open {
                    neighbour: 0,
                    now_ns,
                });
                now_ms
            }
        };
        let on_disk = self.log.as_ref().map_or(0, |log| log.records_on_disk().1);
        for (_, frame) in held.edge.release(on_disk) {
            held.sim.deliver(from_ms, &frame);
        }
        let mut frame = [0u8; WIRE_MAX];
        for step in (0..STEPS).rev() {
            let at = now_ms.saturating_sub(step * STEP_MS).max(from_ms);
            held.sim.step(at);
            while let Some(len) = held.sim.take_for_us(at, &mut frame) {
                held.edge
                    .arrived(0, frame.get(..len).unwrap_or(&[]).to_vec());
            }
        }
        inputs.extend(held.edge.inputs(now_ns));
        for input in inputs {
            // A refused frame is in the evidence and changes nothing; the session goes on.
            self.input(&LogInput::Neighbour(input))?;
            let records = self.log.as_ref().map_or(0, |log| log.records_on_disk().0);
            let Some(made) = regional_neighbours(&mut self.runtime) else {
                continue;
            };
            let sent = std::mem::take(&mut made.sent);
            let told = std::mem::take(&mut made.notices);
            held.edge.hold(records.saturating_sub(1), sent);
            for notice in told {
                let row = format!("NEIGHBOUR\t{}\t{}\n", notice.at_ns, notice.text);
                operator_journal_push(&mut self.journal, row)?;
            }
        }
        Ok(())
    }
}
