//! The whole state of a session as bytes (OA-REG-156): a head that says what it is of, the setup
//! records that put into a new runtime what the run was given, what stands beside the runtime, each
//! part with its name and length, and the SHA-256 of all before it. [`decode`] judges the digest
//! and the head before it touches anything. The log stays the record: a state that is refused costs
//! the time of a replay and nothing else. Class: shell, a child of `runtime`.

use crate::crda_session::state::{pairing_frame_decode, pairing_frame_encode};
use crate::signin::SignInRequest;
use crate::surveillance::rest_state::{rest_state_decode, rest_state_encode};
use crate::surveillance::{surveillance_draw_for_report, surveillance_work, surveillance_work_ref};
use oa_audit_core::Checkpoint;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_quarantine::{queue_release_checkpoint, queue_set_release_checkpoint};

use super::{encode_alert_state, read_alert_state, RegionalRuntime, ALERT_PARTS};
use crate::input_log::{apply_with, decode_input, encode_input, Evidence, InputSide, LogInput};
use crate::input_log_recover::{carried_decode, carried_encode, Carried};
use crate::interfacility::state::{neighbours_decode, neighbours_encode};
use crate::runtime::presentation_state::{presentation_state_decode, presentation_state_encode};
use crate::runtime::read_frame::{read_frame_decode, read_frame_encode};
use crate::runtime::state_part::{flight_state_decode, flight_state_encode};
use crate::surveillance::tracks::{tracker_part_decode, tracker_part_encode};

const MAGIC: [u8; 8] = *b"OASTATE1";
/// Changed by hand with any change of the bytes a state is written in.
pub(crate) const STATE_VERSION: u16 = 26;
/// The magic and the length of the whole, ahead of the rest.
const FRONT: usize = 16;
const DIGEST: usize = 32;
/// The setup records kept, at the most. Each is small, a file being named by its digest, so only a
/// setting changed some thousands of times reaches this; a session past it has no state.
pub(crate) const SETUP_MAX_BYTES: usize = 1 << 20;

/// Where in the log a state was taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Position {
    /// The number of the file the next record is in.
    pub(crate) file: u64,
    pub(crate) next_sequence: u64,
    /// The chain digest of the record before it.
    pub(crate) tail: [u8; 32],
    /// The bytes of that file before the next record, 0 for a state its file begins with.
    pub(crate) offset: u64,
}

/// What a session holds beside its runtime.
#[derive(Clone, Debug, Default)]
pub(crate) struct Beside {
    pub(crate) carried: Carried,
    pub(crate) setup: Setup,
    /// The lag the strip last showed.
    pub(crate) behind_shown: Option<u32>,
    pub(crate) quarantine: Option<Checkpoint>,
}

/// The setup records a session has applied, in their order, as their log holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Setup {
    count: u32,
    bytes: Vec<u8>,
    training: bool,
    nam: bool,
    /// A record could not be kept, so these are not all of them.
    over: bool,
}

/// Why a state is not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StateFault {
    /// Shorter than it says it is.
    Torn,
    /// Not a state, or its bytes are not those that were written.
    Altered,
    Version(u16),
    Rules(u16),
    Adaptation,
    Package,
    Mode,
    /// The log does not have the position the state was taken at.
    Position,
    /// A setup record was refused: the run was not given what the state's run was.
    Setup(String),
    /// A part, by name, and the field of it that does not fit.
    Part(&'static str, String),
}

type PartEncode = fn(&RegionalRuntime, &mut Enc) -> Result<(), String>;
type PartDecode = fn(&mut RegionalRuntime, &mut Dec<'_>) -> Result<(), CodecError>;

/// Every part, in the order it is written and read.
const PARTS: [(&str, PartEncode, PartDecode); 8] = [
    ("tracker", tracker_encode_part, tracker_decode_part),
    ("surveillance", rest_encode_part, rest_decode_part),
    ("alerts", alerts_encode_part, alerts_decode_part),
    ("flights", flights_encode_part, flight_state_decode),
    ("meter", meter_encode_part, meter_decode_part),
    ("neighbours", bridge_encode_part, bridge_decode_part),
    (
        "presentation",
        presentation_encode_part,
        presentation_state_decode,
    ),
    ("last frame", read_frame_encode_part, read_frame_decode),
];

fn meter_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    crate::meter::meter_encode(&runtime.meter, enc);
    Ok(())
}

fn meter_decode_part(runtime: &mut RegionalRuntime, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let room = runtime.profile.max_flights;
    crate::meter::meter_decode(&mut runtime.meter, room, dec)
}

fn read_frame_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    read_frame_encode(runtime, enc).map_err(str::to_owned)
}

fn tracker_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    tracker_part_encode(&runtime.surveillance, enc).map_err(str::to_owned)
}

fn tracker_decode_part(runtime: &mut RegionalRuntime, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    tracker_part_decode(&mut runtime.surveillance, dec)
}

// Its reader wants a surveillance that the setup records have given the run's files and settings.
// It neither reads nor writes what the tracker or the alert nets hold, so its place among them is
// free.
fn rest_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    rest_state_encode(&runtime.surveillance, enc).map_err(str::to_owned)?;
    pairing_frame_encode(runtime.crda.as_deref(), enc);
    Ok(())
}

fn rest_decode_part(runtime: &mut RegionalRuntime, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    rest_state_decode(&mut runtime.surveillance, dec)?;
    pairing_frame_decode(runtime.crda.as_deref_mut(), dec)
}

fn alerts_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    (0..ALERT_PARTS).for_each(|part| encode_alert_state(runtime, part, enc));
    Ok(())
}

fn alerts_decode_part(runtime: &mut RegionalRuntime, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    (0..ALERT_PARTS).try_for_each(|part| read_alert_state(runtime, part, dec))
}

fn flights_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    flight_state_encode(runtime, enc).map_err(str::to_owned)
}

fn bridge_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    neighbours_encode(runtime.neighbours.as_deref(), enc).map_err(str::to_owned)
}

fn bridge_decode_part(runtime: &mut RegionalRuntime, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    runtime.neighbours = neighbours_decode(dec)?;
    Ok(())
}

fn presentation_encode_part(runtime: &RegionalRuntime, enc: &mut Enc) -> Result<(), String> {
    presentation_state_encode(runtime, enc).map_err(str::to_owned)
}

/// Whether `input` puts into a runtime something the run was given that no part writes. Every
/// kind is named, so that a new one does not compile until it is judged.
fn is_setup(input: &LogInput) -> bool {
    use crate::input_log_audit::AuditInput;
    match input {
        LogInput::SetAudit { .. }
        | LogInput::DeferEntries
        | LogInput::EnableSyntheticMsaw
        | LogInput::EnableMsaw { .. }
        | LogInput::WeatherSetup(_)
        | LogInput::Training
        | LogInput::Node
        | LogInput::NamPeer(_)
        | LogInput::SetPosition { .. }
        | LogInput::SeparationSettings(_)
        | LogInput::SessionRules { .. }
        | LogInput::EnableRouteConform(_)
        | LogInput::CrdaConfig { .. }
        | LogInput::WakeConfig { .. }
        | LogInput::CodeBank { .. }
        | LogInput::SuaFile { .. }
        | LogInput::AcquisitionFile { .. }
        | LogInput::TerrainVolumes { .. }
        | LogInput::RadarSetup { .. } => true,
        // The digest of a file given to the run; every other request of theirs changes state.
        LogInput::SignIn(command) => matches!(command.request, SignInRequest::Config { .. }),
        LogInput::Sector(command) => {
            matches!(
                command.request,
                crate::sectors::SectorRequest::Config { .. }
            )
        }
        LogInput::Audit(audit) => matches!(audit, AuditInput::EntryRule),
        LogInput::Step { .. }
        | LogInput::Select { .. }
        | LogInput::Deselect
        | LogInput::ClearSelection
        | LogInput::Console(_)
        | LogInput::TakeArm { .. }
        | LogInput::TakeConfirm { .. }
        | LogInput::TakeExpire { .. }
        | LogInput::TakeCancel
        | LogInput::StepPerformance { .. }
        | LogInput::AlertControl(_)
        | LogInput::CtlApply(_)
        | LogInput::RefuseRow { .. }
        | LogInput::RefuseUnlisted { .. }
        | LogInput::LogBehind { .. }
        | LogInput::HostNotice { .. }
        | LogInput::Power { .. }
        | LogInput::WeatherFile(_)
        | LogInput::Metar(_)
        | LogInput::Notam(_)
        | LogInput::WeatherTrouble { .. }
        | LogInput::RecordEntry(_)
        | LogInput::NamLocal { .. }
        | LogInput::NamReceive(_)
        | LogInput::NamHandoff(_)
        | LogInput::QuarantineAck(_)
        | LogInput::GoesOn
        | LogInput::Hold(_)
        | LogInput::View(_)
        | LogInput::Sua(_)
        | LogInput::Track(_)
        | LogInput::Radar(_)
        | LogInput::EntryRequest(_)
        | LogInput::DisplayReport { .. }
        | LogInput::ChainFlush { .. }
        | LogInput::EntryRefuse { .. }
        | LogInput::EntryApply { .. }
        | LogInput::Neighbour(_) => false,
    }
}

impl Setup {
    /// Keeps `input`, applied with `evidence`, if it is a setup record. A refused one changed
    /// nothing and is not kept. One that cannot be kept leaves the session without a state.
    pub(crate) fn note(&mut self, input: &LogInput, evidence: &Evidence) {
        if self.over || !is_setup(input) || matches!(evidence, Evidence::Refused(_)) {
            return;
        }
        match encode_input(input) {
            Ok((kind, body)) if self.bytes.len().saturating_add(body.len()) < SETUP_MAX_BYTES => {
                self.training |= matches!(input, LogInput::Training);
                self.nam |= matches!(input, LogInput::NamPeer(_));
                self.count = self.count.saturating_add(1);
                record_put(&mut self.bytes, kind, &body);
            }
            _ => {
                self.over = true;
                self.bytes = Vec::new();
            }
        }
    }
}

fn record_put(bytes: &mut Vec<u8>, kind: u8, body: &[u8]) {
    let mut enc = Enc::new();
    enc.u8(kind);
    enc.usize(body.len());
    enc.raw(body);
    bytes.extend_from_slice(&enc.bytes);
}

/// The next `len` bytes, `len` being what the bytes say.
fn sized<'a>(dec: &mut Dec<'a>) -> Result<&'a [u8], CodecError> {
    let len = dec.usize()?;
    dec.rest(len)
}

fn checkpoint_put(enc: &mut Enc, checkpoint: Option<Checkpoint>) {
    enc.bool(checkpoint.is_some());
    if let Some(Checkpoint { count, tail }) = checkpoint {
        enc.u64(count);
        enc.raw(&tail);
    }
}

fn checkpoint_take(dec: &mut Dec<'_>) -> Result<Option<Checkpoint>, CodecError> {
    Ok(if dec.bool()? {
        Some(Checkpoint {
            count: dec.u64()?,
            tail: dec.arr()?,
        })
    } else {
        None
    })
}

fn package_put(enc: &mut Enc, package: Option<[u8; 32]>) {
    enc.bool(package.is_some());
    enc.raw(&package.unwrap_or_default());
}

/// The state of the session of `runtime` and `beside` at `position`. `Err` names what the session
/// holds that is not written, or has grown over its bound.
pub(crate) fn encode(
    runtime: &RegionalRuntime,
    beside: &Beside,
    position: Position,
) -> Result<Vec<u8>, String> {
    encode_into(runtime, beside, position, Vec::new()).map(seal)
}

/// As [`encode`], into `bytes`, whose room is used again, and without the length and the digest:
/// [`seal`] adds them, on the thread that writes the state.
pub(crate) fn encode_into(
    runtime: &RegionalRuntime,
    beside: &Beside,
    position: Position,
    mut bytes: Vec<u8>,
) -> Result<Vec<u8>, String> {
    // It would be read back as a failed session.
    if runtime.failed {
        return Err("failed session".to_owned());
    }
    if beside.setup.nam {
        return Err("NAM peer session".to_owned());
    }
    if beside.setup.over {
        return Err("setup records over their bound".to_owned());
    }
    let mut enc = Enc::new();
    bytes.clear();
    enc.bytes = bytes;
    enc.raw(&MAGIC);
    // The length of the whole, set below.
    enc.u64(0);
    enc.u16(STATE_VERSION);
    enc.u16(crate::session_rules::PRESENT);
    enc.raw(&runtime.adaptation_sha256);
    package_put(&mut enc, runtime.issued_manifest_sha256);
    enc.bool(runtime.session.mode().is_training());
    let Position {
        file,
        next_sequence,
        tail,
        offset,
    } = position;
    enc.u64(file);
    enc.u64(next_sequence);
    enc.raw(&tail);
    enc.u64(offset);
    let Beside {
        carried,
        setup,
        behind_shown,
        quarantine,
    } = beside;
    enc.u32(setup.count);
    enc.usize(setup.bytes.len());
    enc.raw(&setup.bytes);
    carried_encode(carried, &mut enc);
    enc.bool(behind_shown.is_some());
    enc.u32(behind_shown.unwrap_or(0));
    checkpoint_put(&mut enc, *quarantine);
    checkpoint_put(&mut enc, runtime.entry_audit.as_ref().map(|a| a.checkpoint));
    let release = queue_release_checkpoint(&runtime.quarantine_queue);
    checkpoint_put(&mut enc, Some(release));
    for (name, write, _) in PARTS {
        enc.usize(name.len());
        enc.raw(name.as_bytes());
        // Written where it stays, so that no part is held twice; its length is set after it.
        let at = enc.bytes.len();
        enc.u64(0);
        write(runtime, &mut enc)?;
        let len = enc.bytes.len().saturating_sub(at.saturating_add(8));
        set_length(&mut enc.bytes, at, len);
    }
    Ok(enc.bytes)
}

/// Draws the frame read, as the cutoff that made it did. A redraw of the controls, and a display's
/// report, are made on that draw, which no part writes: it is made again from the frame. A run
/// that draws no scope has none.
fn draw_read_frame(runtime: &mut RegionalRuntime) -> Result<(), String> {
    if !runtime.profile.surveillance.render_scope || runtime.presentation_frame().is_none() {
        return Ok(());
    }
    let Some(presentation) = runtime.presentation.take() else {
        return Ok(());
    };
    // The frame counted its drawing when it was made: the counts read stand.
    let work = *surveillance_work_ref(&runtime.surveillance);
    let drawn =
        surveillance_draw_for_report(&mut runtime.surveillance, presentation.decoded_frame());
    *surveillance_work(&mut runtime.surveillance) = work;
    runtime.presentation = Some(presentation);
    drawn
}

/// Sets the eight bytes at `at` to `length`.
fn set_length(bytes: &mut [u8], at: usize, length: usize) {
    if let Some(held) = bytes.get_mut(at..at.saturating_add(8)) {
        held.copy_from_slice(&u64::try_from(length).unwrap_or(u64::MAX).to_le_bytes());
    }
}

/// `bytes` with its length set and its digest behind it.
pub(crate) fn seal(mut bytes: Vec<u8>) -> Vec<u8> {
    let length = bytes.len().saturating_add(DIGEST);
    set_length(&mut bytes, MAGIC.len(), length);
    let digest = oa_sha256::sha256(&bytes);
    bytes.extend_from_slice(&digest);
    bytes
}

/// The bytes between the front and the digest, of a state that is whole and as it was written.
fn whole(bytes: &[u8]) -> Result<&[u8], StateFault> {
    let mut front = Dec::new(bytes);
    let magic: [u8; 8] = front.arr().map_err(|_| StateFault::Torn)?;
    if magic != MAGIC {
        return Err(StateFault::Altered);
    }
    let length = front.u64().map_err(|_| StateFault::Torn)?;
    match u64::try_from(bytes.len()) {
        Ok(held) if held < length => return Err(StateFault::Torn),
        Ok(held) if held == length => {}
        _ => return Err(StateFault::Altered),
    }
    let end = bytes.len().checked_sub(DIGEST).ok_or(StateFault::Altered)?;
    let (body, digest) = bytes.split_at_checked(end).ok_or(StateFault::Altered)?;
    if oa_sha256::sha256(body) != digest {
        return Err(StateFault::Altered);
    }
    body.get(FRONT..).ok_or(StateFault::Altered)
}

/// The head, judged against the run `runtime` was made for.
fn head(dec: &mut Dec<'_>, runtime: &RegionalRuntime) -> Result<(bool, Position), StateFault> {
    let short = |_| StateFault::Altered;
    let version = dec.u16().map_err(short)?;
    if version != STATE_VERSION {
        return Err(StateFault::Version(version));
    }
    let rules = dec.u16().map_err(short)?;
    if rules != crate::session_rules::PRESENT {
        return Err(StateFault::Rules(rules));
    }
    let adaptation: [u8; 32] = dec.arr().map_err(short)?;
    if adaptation != runtime.adaptation_sha256 {
        return Err(StateFault::Adaptation);
    }
    let held = dec.bool().map_err(short)?;
    let package: [u8; 32] = dec.arr().map_err(short)?;
    if held.then_some(package) != runtime.issued_manifest_sha256 {
        return Err(StateFault::Package);
    }
    let training = dec.bool().map_err(short)?;
    // A new runtime is live until its setup says otherwise: one that is training already takes no
    // live state.
    if runtime.session.mode().is_training() && !training {
        return Err(StateFault::Mode);
    }
    let position = Position {
        file: dec.u64().map_err(short)?,
        next_sequence: dec.u64().map_err(short)?,
        tail: dec.arr().map_err(short)?,
        offset: dec.u64().map_err(short)?,
    };
    Ok((training, position))
}

/// Applies the setup records `setup` to `runtime`.
fn set_up(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    setup: &mut Setup,
) -> Result<(), StateFault> {
    let refused = |e: CodecError| StateFault::Setup(e.text());
    let mut dec = Dec::new(&setup.bytes);
    for _ in 0..setup.count {
        let kind = dec.u8().map_err(refused)?;
        let input = decode_input(kind, sized(&mut dec).map_err(refused)?).map_err(refused)?;
        setup.training |= matches!(input, LogInput::Training);
        setup.nam |= matches!(input, LogInput::NamPeer(_));
        match &input {
            // The chain is the old session's, gone on with: not begun again.
            LogInput::SetAudit { registry } => go_on_with_chain(runtime, side, registry)?,
            other => {
                if let Evidence::Refused(why) = apply_with(runtime, side, other).evidence {
                    return Err(StateFault::Setup(why));
                }
            }
        }
    }
    dec.finish().map_err(refused)
}

fn go_on_with_chain(
    runtime: &mut RegionalRuntime,
    side: &InputSide,
    registry: &[u8],
) -> Result<(), StateFault> {
    let audit_log = side
        .entry_audit_path
        .as_ref()
        .and_then(|path| std::path::absolute(path).ok())
        .ok_or_else(|| StateFault::Setup("no audit file path for the entry chain".into()))?;
    let registry = oa_audit_core::parse_principal_registry(registry)
        .map_err(|e| StateFault::Setup(format!("principal registry: {e:?}")))?;
    super::regional_set_entry_audit(
        runtime,
        crate::alert_control::AlertControlAudit {
            audit_log,
            checkpoint: oa_audit_core::genesis(),
            registry,
        },
    );
    Ok(())
}

/// Reads a state into `runtime`, new for the run's configuration and given the run's files, and
/// into `side` the position of its quarantine chain. `has` says whether the log holds a position.
/// A refusal before the first setup record leaves both as they were; after a later one the runtime
/// is not to be used.
pub(crate) fn decode(
    bytes: &[u8],
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    has: &dyn Fn(&Position) -> bool,
) -> Result<(Beside, Position), StateFault> {
    let mut dec = Dec::new(whole(bytes)?);
    let (training, position) = head(&mut dec, runtime)?;
    if !has(&position) {
        return Err(StateFault::Position);
    }
    let short = |e: CodecError| StateFault::Part("head", e.text());
    let mut setup = Setup {
        count: dec.u32().map_err(short)?,
        bytes: sized(&mut dec).map_err(short)?.to_vec(),
        ..Setup::default()
    };
    let carried = carried_decode(&mut dec).map_err(short)?;
    let shown = (dec.bool().map_err(short)?, dec.u32().map_err(short)?);
    let quarantine = checkpoint_take(&mut dec).map_err(short)?;
    let chain = checkpoint_take(&mut dec).map_err(short)?;
    let release = checkpoint_take(&mut dec).map_err(short)?;
    set_up(runtime, side, &mut setup)?;
    if runtime.session.mode().is_training() != training {
        return Err(StateFault::Mode);
    }
    match (runtime.entry_audit.as_mut(), chain) {
        (Some(audit), Some(at)) => audit.checkpoint = at,
        (None, None) => {}
        _ => return Err(StateFault::Setup("entry chain".into())),
    }
    side.quarantine_chain = quarantine;
    if let Some(at) = release {
        queue_set_release_checkpoint(&mut runtime.quarantine_queue, at);
    }
    for (name, _, read) in PARTS {
        let refused = |e: CodecError| StateFault::Part(name, e.text());
        if sized(&mut dec).map_err(refused)? != name.as_bytes() {
            return Err(StateFault::Part(name, "not the part that follows".into()));
        }
        let mut part = Dec::new(sized(&mut dec).map_err(refused)?);
        read(runtime, &mut part)
            .and_then(|()| part.finish())
            .map_err(refused)?;
    }
    dec.finish().map_err(short)?;
    draw_read_frame(runtime).map_err(|why| StateFault::Part("presentation", why))?;
    let beside = Beside {
        carried,
        setup,
        behind_shown: shown.0.then_some(shown.1),
        quarantine,
    };
    Ok((beside, position))
}

#[cfg(test)]
#[path = "session_state_meter_tests.rs"]
mod meter_tests;
#[cfg(test)]
#[path = "session_state_neighbour_tests.rs"]
mod neighbour_state_tests;

#[cfg(test)]
#[path = "session_state_pairing_tests.rs"]
mod pairing_state_tests;

#[cfg(test)]
#[path = "session_state_proof_tests.rs"]
mod proof_tests;

#[cfg(test)]
#[path = "session_state_radar_tests.rs"]
mod radar_tests;

#[cfg(test)]
#[path = "session_state_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "session_state_weather_tests.rs"]
mod weather_state_tests;
