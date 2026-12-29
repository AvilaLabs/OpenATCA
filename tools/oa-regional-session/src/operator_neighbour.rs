//! The neighbouring facility a session of the console may be given: another engine on the same host
//! (`--neighbour`, OA-IFC-037), or in a script or a training session the simulated neighbour of
//! `oa_ifc::sim` (`--simulated-neighbour`, OA-IFC-034). Either is behind the session's edge. A
//! session without the option has none of this.

use super::*;
use crate::interfacility::neighbour_entry::label;
use crate::interfacility::{
    Edge, Facility, LocalWire, NeighbourAction, NeighbourCommand, NeighbourInput,
};
use crate::runtime::{place_of, regional_callsign, regional_neighbours};
use oa_ifc::sim::{Sim, SimConfig};
use oa_ifc::WIRE_MAX;

const FORM: &str =
    "--simulated-neighbour is OURS=CODE,THEIRS=CODE, as KAAA=AAA,KBBB=BBB; correct it and start again";
const FORM_LOCAL: &str =
    "--neighbour is OURS=CODE,THEIRS=CODE,DIRECTORY, as KAAA=AAA,KBBB=BBB,/run/oa; correct it and start again";
const NEEDS_LOG: &str =
    "a neighbour needs --input-log: a frame goes out only once its record is on disk";
const NBR_NO_ACTOR: &str = "NBR requires an ACTOR; enter ACTOR 1 or ACTOR 2";
const NBR_NO_FLIGHT: &str =
    "NBR requires a selected flight that is current; SELECT the flight again";
const NOT_AT_A_DISPLAY: &str =
    "--simulated-neighbour is for a script or a training session: its traffic is not real; leave it out";
const NOT_IN_TRAINING: &str =
    "--neighbour is another engine and training traffic is not real; give --simulated-neighbour";
const IN_THE_LOG: &str =
    "--replay-log takes the neighbour from the log; leave --neighbour and --simulated-neighbour out";
const NO_WIRE: &str =
    "--neighbour needs a directory of this user, one engine for each facility; correct it and start again";
/// The steps the simulated neighbour takes in a cutoff, and the time between them.
const STEPS: i64 = 10;
const STEP_MS: i64 = 100;

/// The neighbour a session is given.
// A7.2: cold struct, one per run.
#[derive(Clone, Debug)]
pub struct NeighbourOption {
    /// The flight feed's code for our facility, as the option gives it.
    code: String,
    own: Facility,
    theirs: Facility,
    /// The directory of the sockets; none for the simulated neighbour.
    dir: Option<PathBuf>,
}

impl NeighbourOption {
    pub(super) fn recorded_as(&self) -> &'static str {
        match self.dir {
            Some(_) => "neighbour",
            None => "simulated_neighbour",
        }
    }
}

/// The neighbour that the option `key` with the value `text` gives.
pub fn option(key: &str, text: &str) -> Result<NeighbourOption, String> {
    let local = key == "--neighbour";
    let form = if local { FORM_LOCAL } else { FORM };
    let (facilities, dir) = if local {
        let (facilities, dir) = text
            .match_indices(',')
            .nth(1)
            .and_then(|(at, _)| Some((text.get(..at)?, text.get(at + 1..)?)))
            .filter(|(_, dir)| !dir.is_empty())
            .ok_or(form)?;
        (facilities, Some(PathBuf::from(dir)))
    } else {
        (text, None)
    };
    let one = |part: &str, positions: &[&str]| -> Result<Facility, String> {
        let (name, code) = part.split_once('=').ok_or(form)?;
        let name = <[u8; 4]>::try_from(name.as_bytes()).map_err(|_| form)?;
        let codes: Vec<&str> = positions.iter().copied().chain([code]).collect();
        Facility::new(name, &codes).map_err(|error| format!("{form} ({error:?})"))
    };
    let (ours, theirs) = facilities.split_once(',').ok_or(form)?;
    // The flights of our own positions are our facility's: the first four characters of their units.
    let positions = crate::commands::UNITS[0].get(..4).unwrap_or(&[]);
    let positions = std::str::from_utf8(positions).map_err(|_| form)?;
    let code = ours.split_once('=').map_or("", |(_, code)| code).to_owned();
    Ok(NeighbourOption {
        code,
        own: one(ours, &[positions])?,
        theirs: one(theirs, &[])?,
        dir,
    })
}

/// Our facility in a session with a sector config: the feed's `code` for it, and what a unit named
/// as each of the config's sectors starts with.
pub(crate) fn own_facility(
    own: &Facility,
    code: &str,
    sectors: &[[u8; 8]],
) -> Result<Facility, String> {
    let mut codes = vec![code.to_owned()];
    for sector in sectors {
        let name = crate::sectors::name_text(sector);
        let first = name.get(..4).unwrap_or(&name).to_owned();
        if !codes.contains(&first) {
            codes.push(first);
        }
    }
    let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
    Facility::new(own.name(), &codes).map_err(|error| format!("{FORM} ({error:?})"))
}

/// Refuses the option where a live picture would show what the simulated neighbour says, where
/// a real one would be told of simulated traffic, and where no log would hold what was sent.
pub(super) fn admit(options: &ConsoleOptions) -> Result<(), String> {
    let Some(neighbour) = &options.neighbour else {
        return Ok(());
    };
    match (&options.mode, &neighbour.dir) {
        (ConsoleMode::Replay { .. }, _) => Err(IN_THE_LOG.into()),
        (_, Some(_)) if options.training.is_some() => Err(NOT_IN_TRAINING.into()),
        (ConsoleMode::Device { .. }, None) if options.training.is_none() => {
            Err(NOT_AT_A_DISPLAY.into())
        }
        (ConsoleMode::Script(_), _) if options.input_log.is_none() => Err(NEEDS_LOG.into()),
        _ => Ok(()),
    }
}

/// What is at the other end of the edge.
enum FarEnd {
    /// The simulated neighbour, and the time it has come to; none before the first cutoff.
    Simulated(Box<Sim>, Option<i64>),
    Local(LocalWire),
}

impl FarEnd {
    /// Gives the far end the frames that are due to it at `now_ms`; what it has sent.
    fn exchange(&mut self, due: Vec<(usize, Vec<u8>)>, now_ms: i64) -> Vec<Vec<u8>> {
        let due = due.into_iter().map(|(_, frame)| frame);
        let (sim, sim_ms) = match self {
            Self::Local(wire) => {
                wire.send(due);
                return wire.arrived().collect();
            }
            Self::Simulated(sim, sim_ms) => (sim, sim_ms),
        };
        let from_ms = sim_ms.replace(now_ms).unwrap_or_else(|| {
            sim.start(now_ms);
            now_ms
        });
        for frame in due {
            sim.deliver(from_ms, &frame);
        }
        let mut sent = Vec::new();
        let mut frame = [0u8; WIRE_MAX];
        for step in (0..STEPS).rev() {
            let at = now_ms.saturating_sub(step * STEP_MS).max(from_ms);
            sim.step(at);
            while let Some(len) = sim.take_for_us(at, &mut frame) {
                sent.push(frame.get(..len).unwrap_or(&[]).to_vec());
            }
        }
        sent
    }
}

/// The neighbour of a session, and the edge it is behind.
// A7.2: cold struct, size guard waived; one per session.
pub(super) struct NeighbourAtEdge {
    edge: Edge,
    far: FarEnd,
    /// Whether the link was asked to open, which the first cutoff does.
    asked: bool,
}

impl SessionRunner {
    /// Configures the neighbour of `option` in the session, before its first cutoff.
    pub(super) fn start_neighbour(
        &mut self,
        option: Option<&NeighbourOption>,
    ) -> Result<(), String> {
        let Some(option) = option else {
            return Ok(());
        };
        if self.log.is_none() {
            return Err(NEEDS_LOG.into());
        }
        let positions = crate::runtime::regional_positions(&self.runtime);
        let own = match positions.sectors {
            Some(sectors) => own_facility(&option.own, &option.code, sectors.sector_names())?,
            None => option.own.clone(),
        };
        let theirs = option.theirs.clone();
        // The second of the start: no earlier start of this facility has had the number.
        let second = clock_stamp(self.wall_start)?.wall_ms / 1_000;
        let session = u32::try_from(second).map_err(|_| "the clock is out of range")?;
        let far = match &option.dir {
            Some(dir) => FarEnd::Local(
                LocalWire::open(dir, own.name(), theirs.name())
                    .map_err(|error| format!("{NO_WIRE} ({error})"))?,
            ),
            None => {
                let sim = Sim::new(SimConfig::normal(), theirs.name(), own.name());
                FarEnd::Simulated(Box::new(sim), None)
            }
        };
        self.strict(&LogInput::Neighbour(NeighbourInput::Start {
            session,
            own,
            neighbours: vec![theirs],
        }))?;
        self.neighbour = Some(Box::new(NeighbourAtEdge {
            edge: Edge::new(1),
            far,
            asked: false,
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
        let mut inputs = Vec::new();
        if !std::mem::replace(&mut held.asked, true) {
            inputs.push(NeighbourInput::Open {
                neighbour: 0,
                now_ns,
            });
        }
        let on_disk = self.log.as_ref().map_or(0, |log| log.records_on_disk().1);
        let due = held.edge.release(on_disk);
        for frame in held.far.exchange(due, now_ns / 1_000_000) {
            held.edge.arrived(0, frame);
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
