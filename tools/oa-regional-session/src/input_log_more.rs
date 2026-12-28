//! Input-log record kinds beyond the cutoff and controller set (shell): the controller-entry
//! audit record, the NAM peer session and its messages, and the manual quarantine handoff. The
//! forms, their binary codec and how replay applies them live here; [`crate::input_log`] holds
//! the dispatch and the shared machinery.

use crate::input_log::{Applied, Evidence, InputSide, Outcome};
use crate::input_log_codec::{
    decode_identity, decode_intent, decode_key, encode_identity, encode_intent, encode_key,
    CodecError, Dec, Enc,
};
use crate::nam_flight::{NamFlightContext, NamHandoffMap, NamHandoffRequest};
use crate::nam_handoff::{nam_session_ingress_local_event, RlaRoute};
use crate::runtime::{
    regional_acknowledge_quarantine_before_commit, regional_receive_nam_flight,
    regional_receive_nam_handoff, regional_record_entry, QuarantineMaintenanceRequest,
    RegionalRuntime,
};
use oa_airspace::core::route::{FixIdentity, Label};
use oa_airspace::shell::route_parse::MagneticVariationSource;
use oa_display::interaction::{FlightIdentity, Intent, Prior};
use oa_nam::session::{self, Config};
use oa_nam::{Facility, Kind, MsgId, Profile, ALL_KINDS};
use oa_quarantine::{InputIdentity, InputSource};

/// Largest framed NAM message the log holds (the codec's own message bound plus framing).
const MAX_NAM_FRAME_BYTES: usize = 64 * 1024;
/// Most magnetic-variation sources one NAM message may carry into the log.
const MAX_VARIATIONS: usize = 4096;
const MAX_TEXT_BYTES: usize = 4096;

/// How a controller entry ended, with the refusal text owned.
// A7.2: cold enum, size guard waived; one per entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryLogResult {
    Accepted,
    Refused(String),
    Expired,
    Undone,
}

/// One controller-entry audit record the session appends (an expired take is one).
// A7.2: cold struct, size guard waived; one per entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryLog {
    pub actor_unit: u32,
    pub identity: FlightIdentity,
    pub intent: Intent,
    pub prior: Option<Prior>,
    pub new_value: Option<Prior>,
    pub result: EntryLogResult,
    pub time_ns: u64,
    pub wall_ms: i64,
    pub monotonic_ns: u64,
}

/// A local event of the NAM peer session (a received message is [`NamReceive`], not this).
// A7.2: cold enum, size guard waived; one per event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamLocalEvent {
    Activate,
    Deactivate,
    ConnectionLost,
    Tick,
    SendAtm(Kind),
    SendResponse { kind: Kind, reference: MsgId },
}

/// One framed NAM message as the runtime consumes it, with the capture context beside it.
// A7.2: cold struct, size guard waived; one per message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamReceive {
    pub frame: Vec<u8>,
    pub now_ms: u64,
    pub context: NamFlightContext,
    pub variations: Vec<MagneticVariationSource>,
    pub profile: Profile,
}

/// One framed NAM handoff message (an RTI, RLA, RTA, RTU, LRM, TOC or AOC) as the runtime
/// consumes it, with the capture context and the unit mapping beside it.
// A7.2: cold struct, size guard waived; one per message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamHandoffReceive {
    pub frame: Vec<u8>,
    pub now_ms: u64,
    /// Whether this centre sent the message (to the peer) and the runtime is given it, as against
    /// one received from the peer.
    pub sent: bool,
    pub request: NamHandoffRequest,
}

/// A manual quarantine handoff: the principal's acknowledgment of the front item of a source.
/// The registry is its text form; a replay checks it into its own audit chain.
// A7.2: cold struct, size guard waived; one per handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuarantineAck {
    pub identity: InputIdentity,
    pub principal: u64,
    pub time_ns: u64,
    pub manual_handoff_ref: String,
    pub registry: Vec<u8>,
}

fn bad(what: &'static str) -> CodecError {
    CodecError::BadValue(what)
}

pub(crate) fn put_text(enc: &mut Enc, text: &[u8]) -> Result<(), CodecError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(bad("text length"));
    }
    enc.u32(u32::try_from(text.len()).map_err(|_| bad("text length"))?);
    enc.raw(text);
    Ok(())
}

fn get_text(dec: &mut Dec<'_>) -> Result<Vec<u8>, CodecError> {
    let len = usize::try_from(dec.u32()?).map_err(|_| bad("text length"))?;
    if len > MAX_TEXT_BYTES {
        return Err(bad("text length"));
    }
    Ok(dec.rest(len)?.to_vec())
}

pub(crate) fn get_string(dec: &mut Dec<'_>) -> Result<String, CodecError> {
    String::from_utf8(get_text(dec)?).map_err(|_| bad("text"))
}

pub(crate) fn put_prior(enc: &mut Enc, prior: Option<Prior>) {
    match prior {
        None => enc.u8(0),
        Some(Prior::None) => enc.u8(1),
        Some(Prior::Altitude(feet)) => {
            enc.u8(2);
            enc.i32(feet);
        }
        Some(Prior::Unit(unit)) => {
            enc.u8(3);
            enc.u32(unit);
        }
        Some(Prior::Other) => enc.u8(4),
    }
}

pub(crate) fn get_prior(dec: &mut Dec<'_>) -> Result<Option<Prior>, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => None,
        1 => Some(Prior::None),
        2 => Some(Prior::Altitude(dec.i32()?)),
        3 => Some(Prior::Unit(dec.u32()?)),
        4 => Some(Prior::Other),
        _ => return Err(CodecError::UnknownTag("prior", tag)),
    })
}

pub fn encode_entry(enc: &mut Enc, entry: &EntryLog) -> Result<(), CodecError> {
    enc.u32(entry.actor_unit);
    encode_identity(enc, &entry.identity);
    encode_intent(enc, &entry.intent);
    put_prior(enc, entry.prior);
    put_prior(enc, entry.new_value);
    match &entry.result {
        EntryLogResult::Accepted => enc.u8(0),
        EntryLogResult::Refused(why) => {
            enc.u8(1);
            put_text(enc, why.as_bytes())?;
        }
        EntryLogResult::Expired => enc.u8(2),
        EntryLogResult::Undone => enc.u8(3),
    }
    enc.u64(entry.time_ns);
    enc.i64(entry.wall_ms);
    enc.u64(entry.monotonic_ns);
    Ok(())
}

pub fn decode_entry(dec: &mut Dec<'_>) -> Result<EntryLog, CodecError> {
    let actor_unit = dec.u32()?;
    let identity = decode_identity(dec)?;
    let intent = decode_intent(dec)?;
    let prior = get_prior(dec)?;
    let new_value = get_prior(dec)?;
    let result = match dec.u8()? {
        0 => EntryLogResult::Accepted,
        1 => EntryLogResult::Refused(get_string(dec)?),
        2 => EntryLogResult::Expired,
        3 => EntryLogResult::Undone,
        tag => return Err(CodecError::UnknownTag("entry result", tag)),
    };
    Ok(EntryLog {
        actor_unit,
        identity,
        intent,
        prior,
        new_value,
        result,
        time_ns: dec.u64()?,
        wall_ms: dec.i64()?,
        monotonic_ns: dec.u64()?,
    })
}

fn kind_tag(kind: Kind) -> u8 {
    ALL_KINDS
        .iter()
        .position(|candidate| *candidate == kind)
        .and_then(|index| u8::try_from(index).ok())
        .unwrap_or(u8::MAX)
}

fn kind_from(tag: u8) -> Result<Kind, CodecError> {
    ALL_KINDS
        .get(usize::from(tag))
        .copied()
        .ok_or(CodecError::UnknownTag("NAM kind", tag))
}

fn put_msg_id(enc: &mut Enc, id: &MsgId) {
    enc.raw(&id.sender.0);
    enc.raw(&id.receiver.0);
    enc.u16(id.number);
}

fn get_msg_id(dec: &mut Dec<'_>) -> Result<MsgId, CodecError> {
    Ok(MsgId {
        sender: Facility(dec.arr()?),
        receiver: Facility(dec.arr()?),
        number: dec.u16()?,
    })
}

fn profile_tag(profile: Profile) -> u8 {
    match profile {
        Profile::Core => 0,
        Profile::EramAttachment2 => 1,
        Profile::RevE => 2,
    }
}

fn profile_from(tag: u8) -> Result<Profile, CodecError> {
    Ok(match tag {
        0 => Profile::Core,
        1 => Profile::EramAttachment2,
        2 => Profile::RevE,
        _ => return Err(CodecError::UnknownTag("NAM profile", tag)),
    })
}

pub fn encode_nam_config(enc: &mut Enc, config: &Config) {
    enc.raw(&config.local.0);
    enc.raw(&config.peer.0);
    enc.u64(config.asm_idle_ms);
    enc.u64(config.asm_response_ms);
    enc.u64(config.irs_timeout_ms);
    enc.u64(config.trs_timeout_ms);
    enc.bool(config.max_irq_retries.is_some());
    enc.u32(config.max_irq_retries.unwrap_or(0));
    enc.bool(config.irq_retry_same_number);
    enc.u64(config.response_timeout_ms);
    enc.u8(config.max_resends);
    enc.bool(config.inactive_ignores_irq);
    enc.u8(profile_tag(config.profile));
}

pub fn decode_nam_config(dec: &mut Dec<'_>) -> Result<Config, CodecError> {
    let local = Facility(dec.arr()?);
    let peer = Facility(dec.arr()?);
    let mut config = session::default_config(local, peer);
    config.asm_idle_ms = dec.u64()?;
    config.asm_response_ms = dec.u64()?;
    config.irs_timeout_ms = dec.u64()?;
    config.trs_timeout_ms = dec.u64()?;
    let has_limit = dec.bool()?;
    let limit = dec.u32()?;
    config.max_irq_retries = has_limit.then_some(limit);
    config.irq_retry_same_number = dec.bool()?;
    config.response_timeout_ms = dec.u64()?;
    config.max_resends = dec.u8()?;
    config.inactive_ignores_irq = dec.bool()?;
    config.profile = profile_from(dec.u8()?)?;
    Ok(config)
}

pub fn encode_nam_local(enc: &mut Enc, event: &NamLocalEvent, now_ms: u64) {
    match *event {
        NamLocalEvent::Activate => enc.u8(0),
        NamLocalEvent::Deactivate => enc.u8(1),
        NamLocalEvent::ConnectionLost => enc.u8(2),
        NamLocalEvent::Tick => enc.u8(3),
        NamLocalEvent::SendAtm(kind) => {
            enc.u8(4);
            enc.u8(kind_tag(kind));
        }
        NamLocalEvent::SendResponse { kind, reference } => {
            enc.u8(5);
            enc.u8(kind_tag(kind));
            put_msg_id(enc, &reference);
        }
    }
    enc.u64(now_ms);
}

pub fn decode_nam_local(dec: &mut Dec<'_>) -> Result<(NamLocalEvent, u64), CodecError> {
    let tag = dec.u8()?;
    let event = match tag {
        0 => NamLocalEvent::Activate,
        1 => NamLocalEvent::Deactivate,
        2 => NamLocalEvent::ConnectionLost,
        3 => NamLocalEvent::Tick,
        4 => NamLocalEvent::SendAtm(kind_from(dec.u8()?)?),
        5 => NamLocalEvent::SendResponse {
            kind: kind_from(dec.u8()?)?,
            reference: get_msg_id(dec)?,
        },
        _ => return Err(CodecError::UnknownTag("NAM local event", tag)),
    };
    Ok((event, dec.u64()?))
}

fn put_label<const N: usize>(enc: &mut Enc, label: &Label<N>) {
    enc.raw(&label.bytes);
    enc.u8(label.len);
}

fn get_label<const N: usize>(dec: &mut Dec<'_>) -> Result<Label<N>, CodecError> {
    let bytes = dec.arr::<N>()?;
    let len = dec.u8()?;
    if usize::from(len) > N {
        return Err(bad("label length"));
    }
    Ok(Label { bytes, len })
}

fn put_fix(enc: &mut Enc, fix: &FixIdentity) {
    put_label(enc, &fix.ident);
    put_label(enc, &fix.region);
    put_label(enc, &fix.scope);
    enc.u8(fix.class);
}

fn get_fix(dec: &mut Dec<'_>) -> Result<FixIdentity, CodecError> {
    Ok(FixIdentity {
        ident: get_label(dec)?,
        region: get_label(dec)?,
        scope: get_label(dec)?,
        class: dec.u8()?,
    })
}

fn put_variation(enc: &mut Enc, source: &MagneticVariationSource) -> Result<(), CodecError> {
    put_fix(enc, &source.reference);
    enc.raw(&source.variation_cdeg.to_le_bytes());
    enc.bool(source.epoch.is_some());
    put_text(enc, source.epoch.as_deref().unwrap_or("").as_bytes())?;
    put_text(enc, source.document.as_bytes())?;
    put_text(enc, source.locator.as_bytes())
}

fn get_variation(dec: &mut Dec<'_>) -> Result<MagneticVariationSource, CodecError> {
    let reference = get_fix(dec)?;
    let variation_cdeg = i16::from_le_bytes(dec.arr()?);
    let has_epoch = dec.bool()?;
    let epoch = get_string(dec)?;
    Ok(MagneticVariationSource {
        reference,
        variation_cdeg,
        epoch: has_epoch.then_some(epoch),
        document: get_string(dec)?,
        locator: get_string(dec)?,
    })
}

fn put_context(enc: &mut Enc, context: &NamFlightContext) {
    encode_key(enc, &context.key);
    enc.raw(&context.route_key.gufi);
    enc.u32(context.route_key.aircraft_address);
    enc.raw(&context.route_key.centre);
    enc.raw(&context.route_key.plan_id);
    enc.raw(&context.plan_id);
    enc.raw(&context.centre);
    enc.u8(context.plan_status);
    enc.i64(context.source_ns);
    enc.i64(context.receipt_ns);
    enc.u16(context.response_number);
}

fn get_context(dec: &mut Dec<'_>) -> Result<NamFlightContext, CodecError> {
    Ok(NamFlightContext {
        key: decode_key(dec)?,
        route_key: oa_flight::trajectory::FlightKey {
            gufi: dec.arr()?,
            aircraft_address: dec.u32()?,
            centre: dec.arr()?,
            plan_id: dec.arr()?,
        },
        plan_id: dec.arr()?,
        centre: dec.arr()?,
        plan_status: dec.u8()?,
        source_ns: dec.i64()?,
        receipt_ns: dec.i64()?,
        response_number: dec.u16()?,
    })
}

pub fn encode_nam_receive(enc: &mut Enc, message: &NamReceive) -> Result<(), CodecError> {
    if message.frame.len() > MAX_NAM_FRAME_BYTES || message.variations.len() > MAX_VARIATIONS {
        return Err(bad("NAM message size"));
    }
    enc.u32(u32::try_from(message.frame.len()).map_err(|_| bad("NAM frame"))?);
    enc.raw(&message.frame);
    enc.u64(message.now_ms);
    put_context(enc, &message.context);
    enc.u8(profile_tag(message.profile));
    enc.u32(u32::try_from(message.variations.len()).map_err(|_| bad("count"))?);
    for source in &message.variations {
        put_variation(enc, source)?;
    }
    Ok(())
}

pub fn decode_nam_receive(dec: &mut Dec<'_>) -> Result<NamReceive, CodecError> {
    let len = usize::try_from(dec.u32()?).map_err(|_| bad("NAM frame"))?;
    if len > MAX_NAM_FRAME_BYTES {
        return Err(bad("NAM frame"));
    }
    let frame = dec.rest(len)?.to_vec();
    let now_ms = dec.u64()?;
    let context = get_context(dec)?;
    let profile = profile_from(dec.u8()?)?;
    let count = usize::try_from(dec.u32()?).map_err(|_| bad("count"))?;
    if count > MAX_VARIATIONS {
        return Err(bad("variation count"));
    }
    let mut variations = Vec::new();
    for _ in 0..count {
        variations.push(get_variation(dec)?);
    }
    Ok(NamReceive {
        frame,
        now_ms,
        context,
        variations,
        profile,
    })
}

fn put_map(enc: &mut Enc, map: &NamHandoffMap) {
    match map.expected_destination_sector {
        Some(sector) => {
            enc.u8(1);
            enc.raw(&sector);
        }
        None => {
            enc.u8(0);
            enc.raw(&[0; 2]);
        }
    }
    enc.raw(&map.origin_unit);
    enc.raw(&map.destination_unit);
    match map.rla_route {
        Some(route) => {
            enc.u8(1);
            enc.raw(&route.facility);
            match route.sector {
                Some(sector) => {
                    enc.u8(1);
                    enc.raw(&sector);
                }
                None => {
                    enc.u8(0);
                    enc.raw(&[0; 2]);
                }
            }
            enc.raw(&route.unit);
        }
        None => enc.u8(0),
    }
}

fn get_sector(dec: &mut Dec<'_>) -> Result<Option<[u8; 2]>, CodecError> {
    let present = dec.bool()?;
    let sector = dec.arr::<2>()?;
    if !present && sector != [0; 2] {
        return Err(bad("sector"));
    }
    Ok(present.then_some(sector))
}

fn get_map(dec: &mut Dec<'_>) -> Result<NamHandoffMap, CodecError> {
    let expected_destination_sector = get_sector(dec)?;
    let origin_unit = dec.arr()?;
    let destination_unit = dec.arr()?;
    let rla_route = if dec.bool()? {
        Some(RlaRoute {
            facility: dec.arr()?,
            sector: get_sector(dec)?,
            unit: dec.arr()?,
        })
    } else {
        None
    };
    Ok(NamHandoffMap {
        expected_destination_sector,
        origin_unit,
        destination_unit,
        rla_route,
    })
}

pub fn encode_nam_handoff(enc: &mut Enc, message: &NamHandoffReceive) -> Result<(), CodecError> {
    if message.frame.len() > MAX_NAM_FRAME_BYTES {
        return Err(bad("NAM message size"));
    }
    enc.u32(u32::try_from(message.frame.len()).map_err(|_| bad("NAM frame"))?);
    enc.raw(&message.frame);
    enc.u64(message.now_ms);
    enc.bool(message.sent);
    put_context(enc, &message.request.context);
    put_map(enc, &message.request.map);
    Ok(())
}

pub fn decode_nam_handoff(dec: &mut Dec<'_>) -> Result<NamHandoffReceive, CodecError> {
    let len = usize::try_from(dec.u32()?).map_err(|_| bad("NAM frame"))?;
    if len > MAX_NAM_FRAME_BYTES {
        return Err(bad("NAM frame"));
    }
    let frame = dec.rest(len)?.to_vec();
    let now_ms = dec.u64()?;
    let sent = dec.bool()?;
    let context = get_context(dec)?;
    let map = get_map(dec)?;
    Ok(NamHandoffReceive {
        frame,
        now_ms,
        sent,
        request: NamHandoffRequest { context, map },
    })
}

fn source_tag(source: InputSource) -> u8 {
    match source {
        InputSource::FlightData => 1,
        InputSource::Surveillance => 2,
        InputSource::Adaptation => 3,
    }
}

fn source_from(tag: u8) -> Result<InputSource, CodecError> {
    Ok(match tag {
        1 => InputSource::FlightData,
        2 => InputSource::Surveillance,
        3 => InputSource::Adaptation,
        _ => return Err(CodecError::UnknownTag("quarantine source", tag)),
    })
}

pub fn encode_ack(enc: &mut Enc, ack: &QuarantineAck) -> Result<(), CodecError> {
    enc.u8(source_tag(ack.identity.source));
    enc.u16(ack.identity.source_instance);
    enc.u64(ack.identity.item_id);
    enc.u64(ack.principal);
    enc.u64(ack.time_ns);
    put_text(enc, ack.manual_handoff_ref.as_bytes())?;
    // The registry has the bound of its own parser, not that of a text.
    if ack.registry.len() > oa_audit_core::MAX_PRINCIPAL_REGISTRY_BYTES {
        return Err(bad("registry length"));
    }
    enc.u32(u32::try_from(ack.registry.len()).map_err(|_| bad("registry length"))?);
    enc.raw(&ack.registry);
    Ok(())
}

fn get_registry(dec: &mut Dec<'_>) -> Result<Vec<u8>, CodecError> {
    let len = usize::try_from(dec.u32()?).map_err(|_| bad("registry length"))?;
    if len > oa_audit_core::MAX_PRINCIPAL_REGISTRY_BYTES {
        return Err(bad("registry length"));
    }
    Ok(dec.rest(len)?.to_vec())
}

pub fn decode_ack(dec: &mut Dec<'_>) -> Result<QuarantineAck, CodecError> {
    let source = source_from(dec.u8()?)?;
    Ok(QuarantineAck {
        identity: InputIdentity {
            source,
            source_instance: dec.u16()?,
            item_id: dec.u64()?,
        },
        principal: dec.u64()?,
        time_ns: dec.u64()?,
        manual_handoff_ref: get_string(dec)?,
        registry: get_registry(dec)?,
    })
}

fn applied(evidence: Evidence, outcome: Outcome) -> Applied {
    Applied {
        evidence,
        frame: None,
        outcome,
    }
}

fn done(text: String) -> Applied {
    applied(Evidence::Done(text), Outcome::None)
}

fn refused(reason: String) -> Applied {
    applied(Evidence::Refused(reason), Outcome::None)
}

pub(crate) fn digest_text(value: &dyn core::fmt::Debug) -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(format!("{value:?}").as_bytes()))
}

/// The record the entry chain keeps of a logged entry.
pub(crate) fn record_of(entry: &EntryLog) -> crate::entry_audit::EntryRecord<'_> {
    let result = match &entry.result {
        EntryLogResult::Accepted => crate::entry_audit::EntryResult::Accepted,
        EntryLogResult::Refused(why) => crate::entry_audit::EntryResult::Refused(why),
        EntryLogResult::Expired => crate::entry_audit::EntryResult::Expired,
        EntryLogResult::Undone => crate::entry_audit::EntryResult::Undone,
    };
    crate::entry_audit::EntryRecord {
        acted: None,
        actor_unit: entry.actor_unit,
        identity: entry.identity,
        intent: entry.intent,
        prior: entry.prior,
        new_value: entry.new_value,
        result,
        time_ns: entry.time_ns,
        wall_ms: entry.wall_ms,
        monotonic_ns: entry.monotonic_ns,
    }
}

/// Appends the entry to the entry chain; the evidence is the chain sequence it took.
pub fn apply_entry(runtime: &mut RegionalRuntime, entry: &EntryLog) -> Applied {
    match regional_record_entry(runtime, &record_of(entry)) {
        Ok(sequence) => done(sequence.map_or_else(|| "-".to_owned(), |s| s.to_string())),
        Err(reason) => refused(reason),
    }
}

/// Configures the NAM peer session. The configuration is adaptation, but it is not part of the
/// runtime the log header hashes, so it is logged once as a setup record before the first message.
pub fn apply_nam_peer(side: &mut InputSide, config: &Config) -> Applied {
    side.nam_ingress = Some(crate::nam_handoff::nam_session_ingress_new(*config));
    done("nam peer configured".into())
}

pub fn apply_nam_local(side: &mut InputSide, event: &NamLocalEvent, now_ms: u64) -> Applied {
    let Some(ingress) = side.nam_ingress.as_mut() else {
        return refused("no NAM peer was configured".into());
    };
    let event = match *event {
        NamLocalEvent::Activate => session::Event::Activate,
        NamLocalEvent::Deactivate => session::Event::Deactivate,
        NamLocalEvent::ConnectionLost => session::Event::ConnectionLost,
        NamLocalEvent::Tick => session::Event::Tick,
        NamLocalEvent::SendAtm(kind) => session::Event::SendAtm(kind),
        NamLocalEvent::SendResponse { kind, reference } => {
            session::Event::SendResponse { kind, reference }
        }
    };
    match nam_session_ingress_local_event(ingress, event, now_ms) {
        Ok(actions) => done(format!("nam local {}", digest_text(&actions))),
        Err(error) => refused(format!("nam local refused: {error:?}")),
    }
}

pub fn apply_nam_receive(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    message: &NamReceive,
) -> Applied {
    let Some(ingress) = side.nam_ingress.as_mut() else {
        return refused("no NAM peer was configured".into());
    };
    let result = regional_receive_nam_flight(
        runtime,
        ingress,
        &message.frame,
        message.now_ms,
        message.context,
        &message.variations,
        message.profile,
    );
    match result {
        Ok((ingress_result, flight)) => {
            let text = format!(
                "nam message gaps={} flight={}",
                ingress_result.sequence_gap_count,
                digest_text(&flight)
            );
            let outcome = Outcome::Nam(Box::new((ingress_result, flight)));
            applied(Evidence::Done(text), outcome)
        }
        Err(error) => refused(format!("nam message refused: {error:?}")),
    }
}

pub fn apply_nam_handoff(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    message: &NamHandoffReceive,
) -> Applied {
    let Some(ingress) = side.nam_ingress.as_mut() else {
        return refused("no NAM peer was configured".into());
    };
    if message.sent {
        return match crate::runtime::regional_send_nam_handoff(
            runtime,
            ingress,
            &message.frame,
            message.request,
        ) {
            Ok(handoff) => {
                let text = format!("nam handoff sent result={}", digest_text(&handoff));
                let outcome = Outcome::NamHandoffSent(Box::new(handoff));
                applied(Evidence::Done(text), outcome)
            }
            Err(error) => refused(format!("nam handoff send refused: {error:?}")),
        };
    }
    match regional_receive_nam_handoff(
        runtime,
        ingress,
        &message.frame,
        message.now_ms,
        message.request,
    ) {
        Ok((ingress_result, handoff)) => {
            let text = format!(
                "nam handoff gaps={} result={}",
                ingress_result.sequence_gap_count,
                digest_text(&handoff)
            );
            let outcome = Outcome::NamHandoff(Box::new((ingress_result, handoff)));
            applied(Evidence::Done(text), outcome)
        }
        Err(error) => refused(format!("nam handoff refused: {error:?}")),
    }
}

pub(crate) fn chain_text(checkpoint: &oa_audit_core::Checkpoint) -> String {
    format!(
        "chain={}:{}",
        checkpoint.count,
        oa_sha256::to_hex(&checkpoint.tail)
    )
}

/// Audits and acknowledges the front quarantine item. The chain is the side's own: a replay
/// rebuilds it from genesis in its own file, and the evidence carries its position.
pub fn apply_ack(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    ack: &QuarantineAck,
) -> Applied {
    let Some(audit_log) = side.quarantine_audit_path.clone() else {
        return refused("no audit file path for the quarantine chain".into());
    };
    let registry = match oa_audit_core::parse_principal_registry(&ack.registry) {
        Ok(registry) => registry,
        Err(error) => return refused(format!("principal registry: {error:?}")),
    };
    let request = QuarantineMaintenanceRequest {
        source: ack.identity.source,
        expected_identity: ack.identity,
        audit_log: &audit_log,
        expected_checkpoint: side.quarantine_chain.unwrap_or_else(oa_audit_core::genesis),
        principal_registry: &registry,
        principal: ack.principal,
        time_ns: ack.time_ns,
        manual_handoff_ref: &ack.manual_handoff_ref,
    };
    match regional_acknowledge_quarantine_before_commit(runtime, request) {
        Ok(receipt) => {
            side.quarantine_chain = Some(receipt.audit_checkpoint);
            let text = format!(
                "quarantine acknowledged {:?} {}",
                receipt.event,
                chain_text(&receipt.audit_checkpoint)
            );
            applied(Evidence::Done(text), Outcome::Ack(receipt))
        }
        Err(reason) => refused(reason),
    }
}
