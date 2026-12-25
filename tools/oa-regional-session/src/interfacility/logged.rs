//! The exchange with the neighbours as inputs of the session (record kind 61, OA-IFC-034): each is
//! logged before the bridge acts on it, so that a replay, a restart and a standby make the same
//! bridge, the same flights and the same frames to send.

use super::{neighbour_entry, ControllerNotice, Facility, Interfacility, NeighbourCommand};
use crate::flight::FlightDriver;
use crate::input_log::{chain_text, done_evidence, waiting_applied, Applied, Outcome};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::runtime::{regional_neighbours, with_neighbours, Admitted, RegionalRuntime};
use oa_ifc::WIRE_MAX;

/// The record kind of every [`NeighbourInput`].
pub const NEIGHBOUR_RECORD_KIND: u8 = 61;
/// The most neighbours, and the most feed codes of a facility, a record may name.
const MAX_CODES: usize = 16;

pub(crate) const NOT_STARTED: &str = "no neighbour is configured in this session";
const STARTED_TWICE: &str = "the neighbours are configured twice";
const FRAME_TOO_LONG: CodecError = CodecError::BadValue("neighbour frame length");

/// One input of the exchange, in the form it is logged. Every time is the session's, never a clock's.
// A7.2: cold enum, size guard waived; one per record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NeighbourInput {
    /// The facilities, and the number of this start, which no earlier start has had.
    Start {
        session: u32,
        own: Facility,
        neighbours: Vec<Facility>,
    },
    /// The link to a neighbour is asked to open, or closed.
    Open {
        neighbour: u8,
        now_ns: i64,
    },
    Close {
        neighbour: u8,
        now_ns: i64,
    },
    /// What arrived from a neighbour, as it arrived.
    Frame {
        neighbour: u8,
        now_ns: i64,
        bytes: Vec<u8>,
    },
    /// The time has come to `now_ns`.
    Tick {
        now_ns: i64,
    },
    /// Another engine goes on with the session the log made, under its own start number.
    OwnRun {
        session: u32,
        now_ns: i64,
    },
    /// Our controller's entry to a neighbour (OA-IFC-035).
    Entry(NeighbourCommand),
}

/// The bridge in a session, and what the last input made of it.
// A7.2: cold struct, size guard waived; one per session that has a neighbour.
pub struct Neighbours {
    pub(crate) bridge: Interfacility,
    /// The frames the last input wants sent, and to whom.
    pub sent: Vec<(usize, Vec<u8>)>,
    /// What the last input has for the controller.
    pub notices: Vec<ControllerNotice>,
}

impl Neighbours {
    pub fn bridge(&self) -> &Interfacility {
        &self.bridge
    }
}

pub(crate) fn encode(enc: &mut Enc, input: &NeighbourInput) -> Result<u8, CodecError> {
    match input {
        NeighbourInput::Start {
            session,
            own,
            neighbours,
        } => {
            enc.u8(1);
            enc.u32(*session);
            encode_facility(enc, own)?;
            enc.u8(u8::try_from(neighbours.len()).map_err(|_| CodecError::BadValue("count"))?);
            for facility in neighbours {
                encode_facility(enc, facility)?;
            }
        }
        NeighbourInput::Open { neighbour, now_ns } => {
            enc.u8(2);
            enc.u8(*neighbour);
            enc.i64(*now_ns);
        }
        NeighbourInput::Close { neighbour, now_ns } => {
            enc.u8(3);
            enc.u8(*neighbour);
            enc.i64(*now_ns);
        }
        NeighbourInput::Frame {
            neighbour,
            now_ns,
            bytes,
        } => {
            if bytes.len() > WIRE_MAX {
                return Err(FRAME_TOO_LONG);
            }
            enc.u8(4);
            enc.u8(*neighbour);
            enc.i64(*now_ns);
            enc.raw(bytes);
        }
        NeighbourInput::Tick { now_ns } => {
            enc.u8(5);
            enc.i64(*now_ns);
        }
        NeighbourInput::OwnRun { session, now_ns } => {
            enc.u8(6);
            enc.u32(*session);
            enc.i64(*now_ns);
        }
        NeighbourInput::Entry(command) => {
            enc.u8(7);
            neighbour_entry::encode(enc, command);
        }
    }
    Ok(NEIGHBOUR_RECORD_KIND)
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<NeighbourInput, CodecError> {
    Ok(match dec.u8()? {
        1 => {
            let session = dec.u32()?;
            let own = decode_facility(dec)?;
            let neighbours = (0..dec.u8()?).map(|_| decode_facility(dec));
            NeighbourInput::Start {
                session,
                own,
                neighbours: neighbours.collect::<Result<_, _>>()?,
            }
        }
        2 => NeighbourInput::Open {
            neighbour: dec.u8()?,
            now_ns: dec.i64()?,
        },
        3 => NeighbourInput::Close {
            neighbour: dec.u8()?,
            now_ns: dec.i64()?,
        },
        4 => {
            let (neighbour, now_ns, len) = (dec.u8()?, dec.i64()?, dec.remaining());
            if len > WIRE_MAX {
                return Err(FRAME_TOO_LONG);
            }
            NeighbourInput::Frame {
                neighbour,
                now_ns,
                bytes: dec.rest(len)?.to_vec(),
            }
        }
        5 => NeighbourInput::Tick { now_ns: dec.i64()? },
        6 => NeighbourInput::OwnRun {
            session: dec.u32()?,
            now_ns: dec.i64()?,
        },
        7 => NeighbourInput::Entry(neighbour_entry::decode(dec)?),
        other => return Err(CodecError::UnknownTag("neighbour input", other)),
    })
}

pub(super) fn encode_facility(enc: &mut Enc, facility: &Facility) -> Result<(), CodecError> {
    let codes = facility.codes();
    if codes.len() > MAX_CODES {
        return Err(CodecError::BadValue("feed codes"));
    }
    enc.raw(&facility.name());
    enc.u8(u8::try_from(codes.len()).map_err(|_| CodecError::BadValue("feed codes"))?);
    for code in codes {
        enc.raw(code);
    }
    Ok(())
}

pub(super) fn decode_facility(dec: &mut Dec<'_>) -> Result<Facility, CodecError> {
    let bad = CodecError::BadValue("feed codes");
    let name = dec.arr::<4>()?;
    let count = dec.u8()?;
    if usize::from(count) > MAX_CODES {
        return Err(bad);
    }
    let mut codes = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let code = dec.arr::<4>()?;
        let text = core::str::from_utf8(&code).map_err(|_| CodecError::BadValue("feed codes"))?;
        codes.push(text.trim_end_matches('\0').to_owned());
    }
    let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
    Facility::new(name, &codes).map_err(|_| bad)
}

/// Applies one input: the live session and its replay both come through here. The evidence holds the
/// digest of what the bridge wants sent and of what it has for the controller.
pub(crate) fn apply(runtime: &mut RegionalRuntime, input: &NeighbourInput) -> Applied {
    match input {
        NeighbourInput::Start {
            session,
            own,
            neighbours,
        } => return done_evidence(start(runtime, *session, own, neighbours)),
        NeighbourInput::Entry(command) => {
            return apply_entry(runtime, command);
        }
        _ => {}
    }
    let Some((done, links, notices)) = with_neighbours(runtime, |held, flights, centre| {
        let lost = held.bridge.peer_links();
        let done = act(&mut held.bridge, input, flights, centre);
        held.sent = held.bridge.take_outbound();
        held.notices = held.bridge.take_notices();
        let done = done.map(|what| {
            format!(
                "neighbour {what}: {} to send {}, {} notices {}",
                held.sent.len(),
                digest(held.sent.iter().map(|(to, frame)| (*to, frame.as_slice()))),
                held.notices.len(),
                digest(held.notices.iter().map(|n| (0, n.text.as_bytes()))),
            )
        });
        let links = held.bridge.peer_links();
        let links = (links != lost).then_some(links);
        (done, links, held.notices.clone())
    }) else {
        return done_evidence(Err(NOT_STARTED.into()));
    };
    if let Some(links) = links {
        crate::runtime::regional_set_peer_links(runtime, &links);
    }
    crate::runtime::tell_neighbour_notices(runtime, &notices);
    done_evidence(done)
}

/// An entry of our controller: it waits for its record where the session defers its records, and is
/// recorded and made at once where it does not. What it sends is in the evidence of the next input.
fn apply_entry(runtime: &mut RegionalRuntime, command: &NeighbourCommand) -> Applied {
    let result = match crate::runtime::regional_neighbour_entry(runtime, command) {
        Admitted::Done(result) => result,
        Admitted::Waiting(ticket) => return waiting_applied(runtime, "neighbour entry", ticket),
    };
    let chain = crate::runtime::regional_entry_checkpoint(runtime)
        .map_or_else(|| "chain=none".into(), |at| chain_text(&at));
    let mut applied = done_evidence(match &result {
        Ok(sequence) => Ok(format!("neighbour entry audit={sequence} {chain}")),
        Err(reason) => Err(format!("{reason} {chain}")),
    });
    applied.outcome = Outcome::Neighbour(result);
    applied
}

/// What an engine that goes on with the session of another logs before its first cutoff; nothing
/// where the session has no neighbour. `now_ms` is the time of day, which numbers the start: past
/// the start before it whatever that clock says.
pub(crate) fn own_run(
    runtime: &mut RegionalRuntime,
    now_ms: i64,
) -> Option<crate::input_log::LogInput> {
    let before = regional_neighbours(runtime)?.bridge.session;
    let session = u32::try_from(now_ms / 1_000).unwrap_or(0);
    let input = NeighbourInput::OwnRun {
        session: session.max(before.saturating_add(1)),
        now_ns: crate::runtime::regional_clock_ns(runtime).unwrap_or(0),
    };
    Some(crate::input_log::LogInput::Neighbour(input))
}

fn start(
    runtime: &mut RegionalRuntime,
    session: u32,
    own: &Facility,
    neighbours: &[Facility],
) -> Result<String, String> {
    if regional_neighbours(runtime).is_some() {
        return Err(STARTED_TWICE.into());
    }
    let mut bridge = Interfacility::new(own.clone(), 1, session);
    for facility in neighbours {
        bridge
            .add_neighbour(facility.clone())
            .map_err(|error| format!("a neighbour is refused: {error:?}"))?;
    }
    let held = Neighbours {
        bridge,
        sent: Vec::new(),
        notices: Vec::new(),
    };
    crate::runtime::start_neighbours(runtime, held);
    Ok(format!("neighbours {}", neighbours.len()))
}

fn act(
    bridge: &mut Interfacility,
    input: &NeighbourInput,
    flights: &mut FlightDriver,
    centre: [u8; 4],
) -> Result<&'static str, String> {
    let refused = |error| format!("the neighbour input is refused: {error:?}");
    match input {
        NeighbourInput::Open { neighbour, now_ns } => bridge
            .open(usize::from(*neighbour), *now_ns)
            .map(|()| "link opened")
            .map_err(refused),
        NeighbourInput::Close { neighbour, now_ns } => bridge
            .close(usize::from(*neighbour), *now_ns, flights)
            .map(|()| "link closed")
            .map_err(refused),
        NeighbourInput::Frame {
            neighbour,
            now_ns,
            bytes,
        } => {
            bridge.bind_asked(flights, centre, bytes);
            bridge
                .receive(usize::from(*neighbour), *now_ns, bytes, flights)
                .map(|()| "frame")
                .map_err(refused)
        }
        NeighbourInput::Tick { now_ns } => {
            bridge.tick(*now_ns, flights);
            Ok("tick")
        }
        NeighbourInput::OwnRun { session, now_ns } => {
            bridge.begin_own_run(*session, *now_ns, flights);
            Ok("own run")
        }
        // Neither comes here: see `apply`.
        NeighbourInput::Start { .. } | NeighbourInput::Entry(_) => Err(NOT_STARTED.into()),
    }
}

/// The digest of a list, each item with its number and its length before it.
fn digest<'a>(items: impl Iterator<Item = (usize, &'a [u8])>) -> String {
    let mut all = Vec::new();
    for (number, bytes) in items {
        all.extend_from_slice(&(number as u64).to_le_bytes());
        all.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        all.extend_from_slice(bytes);
    }
    oa_sha256::to_hex(&oa_sha256::sha256(&all))
}
