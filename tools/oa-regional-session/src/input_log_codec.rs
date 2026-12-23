//! Lossless binary form of every input the regional session consumes (shell). The input log
//! ([`crate::input_log`]) stores these bytes; replay decodes them back to the exact values the
//! live session applied. Every decode is bounds-checked and refuses an unknown tag.

use crate::entry_audit::Stamp;
use crate::input::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, OperatorCommand,
    PositionAccuracy, RouteFixInput, RouteTextRef, RouteTexts, SourceKind, MAX_FILED_ROUTE_BYTES,
    MAX_LABEL_BYTES, MAX_ROUTE_FIXES,
};
use crate::ReceiptBatch;
use oa_display::interaction::{FlightIdentity, Intent};
use oa_flight::FlightKey;
use oa_track::source_contract::ReportKind;

/// Why a record body did not decode.
// A7.2: cold enum, size guard waived; one per refused record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    TrailingBytes,
    UnknownTag(&'static str, u8),
    /// A tag an older log used for a record this build no longer reads: refused by name, never read
    /// as another record.
    RetiredTag(&'static str, u8),
    BadValue(&'static str),
}

impl CodecError {
    pub fn text(self) -> String {
        match self {
            Self::Truncated => "record body ends inside a field".into(),
            Self::TrailingBytes => "record body has bytes after its last field".into(),
            Self::UnknownTag(what, tag) => format!("unknown {what} tag {tag}"),
            Self::RetiredTag(what, tag) => format!(
                "{what} tag {tag} is retired: an older log's immediate RELIEF record, which this build does not replay"
            ),
            Self::BadValue(what) => format!("invalid {what}"),
        }
    }
}

/// Appends fixed-width little-endian fields.
pub struct Enc {
    pub bytes: Vec<u8>,
}

impl Enc {
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }
    pub fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }
    pub fn bool(&mut self, value: bool) {
        self.bytes.push(u8::from(value));
    }
    pub fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn i64(&mut self, value: i64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn u128(&mut self, value: u128) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }
    pub fn raw(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }
    fn opt_i32(&mut self, value: Option<i32>) {
        self.bool(value.is_some());
        self.i32(value.unwrap_or(0));
    }
}

impl Default for Enc {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads fixed-width little-endian fields without indexing.
pub struct Dec<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Dec<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    /// Bytes not yet read.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }
    pub fn finish(&self) -> Result<(), CodecError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(CodecError::TrailingBytes)
        }
    }
    fn take(&mut self, count: usize) -> Result<&'a [u8], CodecError> {
        let end = self.pos.checked_add(count).ok_or(CodecError::Truncated)?;
        let slice = self.buf.get(self.pos..end).ok_or(CodecError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }
    pub fn arr<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        self.take(N)?.try_into().map_err(|_| CodecError::Truncated)
    }
    pub fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(u8::from_le_bytes(self.arr()?))
    }
    pub fn bool(&mut self) -> Result<bool, CodecError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(CodecError::UnknownTag("bool", tag)),
        }
    }
    pub fn u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    pub fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    pub fn i32(&mut self) -> Result<i32, CodecError> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    pub fn u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    pub fn i64(&mut self) -> Result<i64, CodecError> {
        Ok(i64::from_le_bytes(self.arr()?))
    }
    pub fn u128(&mut self) -> Result<u128, CodecError> {
        Ok(u128::from_le_bytes(self.arr()?))
    }
    pub fn rest(&mut self, count: usize) -> Result<&'a [u8], CodecError> {
        self.take(count)
    }
    fn opt_i32(&mut self) -> Result<Option<i32>, CodecError> {
        let present = self.bool()?;
        let value = self.i32()?;
        Ok(present.then_some(value))
    }
}

pub fn encode_stamp(enc: &mut Enc, stamp: Stamp) {
    enc.i64(stamp.wall_ms);
    enc.u64(stamp.monotonic_ns);
}

pub fn decode_stamp(dec: &mut Dec<'_>) -> Result<Stamp, CodecError> {
    Ok(Stamp {
        wall_ms: dec.i64()?,
        monotonic_ns: dec.u64()?,
    })
}

pub fn encode_identity(enc: &mut Enc, identity: &FlightIdentity) {
    enc.raw(&identity.gufi);
    enc.u32(identity.aircraft_address);
    enc.raw(&identity.centre);
    enc.raw(&identity.plan_id);
}

pub fn decode_identity(dec: &mut Dec<'_>) -> Result<FlightIdentity, CodecError> {
    Ok(FlightIdentity {
        gufi: dec.arr()?,
        aircraft_address: dec.u32()?,
        centre: dec.arr()?,
        plan_id: dec.arr()?,
    })
}

pub(crate) fn encode_key(enc: &mut Enc, key: &FlightKey) {
    enc.u128(key.gufi);
    enc.raw(&key.callsign);
    enc.raw(&key.dep);
    enc.raw(&key.arr);
    enc.u8(key.kind);
}

pub(crate) fn decode_key(dec: &mut Dec<'_>) -> Result<FlightKey, CodecError> {
    Ok(FlightKey {
        gufi: dec.u128()?,
        callsign: dec.arr()?,
        dep: dec.arr()?,
        arr: dec.arr()?,
        kind: dec.u8()?,
    })
}

fn handoff_tag(operation: HandoffOperation) -> u8 {
    match operation {
        HandoffOperation::Update => 0,
        HandoffOperation::Offer => 1,
        HandoffOperation::Accept => 2,
        HandoffOperation::Take => 3,
        HandoffOperation::Retract => 4,
        HandoffOperation::Fail => 5,
    }
}

fn handoff_from(tag: u8) -> Result<HandoffOperation, CodecError> {
    Ok(match tag {
        0 => HandoffOperation::Update,
        1 => HandoffOperation::Offer,
        2 => HandoffOperation::Accept,
        3 => HandoffOperation::Take,
        4 => HandoffOperation::Retract,
        5 => HandoffOperation::Fail,
        _ => return Err(CodecError::UnknownTag("handoff", tag)),
    })
}

fn encode_flight_op(enc: &mut Enc, op: &FlightOperation) {
    match *op {
        FlightOperation::SetPlan { plan_id, status } => {
            enc.u8(0);
            enc.raw(&plan_id);
            enc.u8(status);
        }
        FlightOperation::Depart => enc.u8(1),
        FlightOperation::Complete => enc.u8(2),
        FlightOperation::Cancel => enc.u8(3),
        FlightOperation::Drop => enc.u8(4),
        FlightOperation::SetPlanByKey {
            key,
            plan_id,
            status,
        } => {
            enc.u8(5);
            encode_key(enc, &key);
            enc.raw(&plan_id);
            enc.u8(status);
        }
        FlightOperation::CancelPlanByKey { key, plan_id } => {
            enc.u8(6);
            encode_key(enc, &key);
            enc.raw(&plan_id);
        }
        FlightOperation::AssignAltitude { altitude_ft } => {
            enc.u8(7);
            enc.i32(altitude_ft);
        }
        FlightOperation::ClearAssignedAltitude => enc.u8(8),
        FlightOperation::SetInterimAltitude { altitude_ft } => {
            enc.u8(9);
            enc.opt_i32(altitude_ft);
        }
        FlightOperation::SetOwner { unit } => {
            enc.u8(10);
            enc.raw(&unit);
        }
        FlightOperation::SetOwnerParts {
            unit_code,
            sector_code,
        } => {
            enc.u8(11);
            enc.raw(&unit_code);
            enc.raw(&sector_code);
        }
        FlightOperation::AssignAltitudeForm { form, a_ft, b_ft } => {
            enc.u8(21);
            enc.u8(form);
            enc.i32(a_ft);
            enc.i32(b_ft);
        }
        FlightOperation::AltitudeFormNotCarried { interim } => {
            enc.u8(22);
            enc.bool(interim);
        }
        FlightOperation::SetOwnerFromFeed {
            unit_code,
            sector_code,
        } => {
            enc.u8(23);
            enc.raw(&unit_code);
            enc.raw(&sector_code);
        }
        FlightOperation::SetOwnerByKey { key, unit } => {
            enc.u8(12);
            encode_key(enc, &key);
            enc.raw(&unit);
        }
        FlightOperation::SetAddress => enc.u8(13),
        FlightOperation::Live => enc.u8(19),
        FlightOperation::SetDoubt { mask } => {
            enc.u8(14);
            enc.u8(mask);
        }
        FlightOperation::DoubtByKey { key, mask, stands } => {
            enc.u8(24);
            encode_key(enc, &key);
            enc.u8(mask);
            enc.bool(stands);
        }
        FlightOperation::SetIdentity {
            callsign,
            departure,
            arrival,
        } => {
            enc.u8(15);
            enc.raw(&callsign);
            enc.raw(&departure);
            enc.raw(&arrival);
        }
        FlightOperation::Handoff { operation, unit } => {
            enc.u8(16);
            enc.u8(handoff_tag(operation));
            enc.raw(&unit);
        }
        FlightOperation::SetAircraftType { code } => {
            enc.u8(18);
            enc.raw(&code);
        }
        FlightOperation::SetBeacon { code } => {
            enc.u8(20);
            enc.u16(code);
        }
        FlightOperation::HandoffByKey {
            key,
            operation,
            from_unit,
            to_unit,
        } => {
            enc.u8(17);
            encode_key(enc, &key);
            enc.u8(handoff_tag(operation));
            enc.raw(&from_unit);
            enc.raw(&to_unit);
        }
    }
}

fn decode_flight_op(dec: &mut Dec<'_>) -> Result<FlightOperation, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => FlightOperation::SetPlan {
            plan_id: dec.arr()?,
            status: dec.u8()?,
        },
        1 => FlightOperation::Depart,
        2 => FlightOperation::Complete,
        3 => FlightOperation::Cancel,
        4 => FlightOperation::Drop,
        5 => FlightOperation::SetPlanByKey {
            key: decode_key(dec)?,
            plan_id: dec.arr()?,
            status: dec.u8()?,
        },
        6 => FlightOperation::CancelPlanByKey {
            key: decode_key(dec)?,
            plan_id: dec.arr()?,
        },
        7 => FlightOperation::AssignAltitude {
            altitude_ft: dec.i32()?,
        },
        8 => FlightOperation::ClearAssignedAltitude,
        9 => FlightOperation::SetInterimAltitude {
            altitude_ft: dec.opt_i32()?,
        },
        10 => FlightOperation::SetOwner { unit: dec.arr()? },
        11 => FlightOperation::SetOwnerParts {
            unit_code: dec.arr()?,
            sector_code: dec.arr()?,
        },
        21 => FlightOperation::AssignAltitudeForm {
            form: dec.u8()?,
            a_ft: dec.i32()?,
            b_ft: dec.i32()?,
        },
        22 => FlightOperation::AltitudeFormNotCarried {
            interim: dec.bool()?,
        },
        23 => FlightOperation::SetOwnerFromFeed {
            unit_code: dec.arr()?,
            sector_code: dec.arr()?,
        },
        12 => FlightOperation::SetOwnerByKey {
            key: decode_key(dec)?,
            unit: dec.arr()?,
        },
        13 => FlightOperation::SetAddress,
        19 => FlightOperation::Live,
        14 => FlightOperation::SetDoubt { mask: dec.u8()? },
        24 => FlightOperation::DoubtByKey {
            key: decode_key(dec)?,
            mask: dec.u8()?,
            stands: dec.bool()?,
        },
        15 => FlightOperation::SetIdentity {
            callsign: dec.arr()?,
            departure: dec.arr()?,
            arrival: dec.arr()?,
        },
        16 => FlightOperation::Handoff {
            operation: handoff_from(dec.u8()?)?,
            unit: dec.arr()?,
        },
        17 => FlightOperation::HandoffByKey {
            key: decode_key(dec)?,
            operation: handoff_from(dec.u8()?)?,
            from_unit: dec.arr()?,
            to_unit: dec.arr()?,
        },
        18 => FlightOperation::SetAircraftType { code: dec.arr()? },
        20 => FlightOperation::SetBeacon { code: dec.u16()? },
        _ => return Err(CodecError::UnknownTag("flight operation", tag)),
    })
}

pub(crate) fn encode_intent(enc: &mut Enc, intent: &Intent) {
    match *intent {
        Intent::SetAssignedAltitude(feet) => {
            enc.u8(0);
            enc.i32(feet);
        }
        Intent::ClearAssignedAltitude => enc.u8(1),
        Intent::SetInterimAltitude(feet) => {
            enc.u8(2);
            enc.i32(feet);
        }
        Intent::ClearInterimAltitude => enc.u8(3),
        Intent::OfferHandoff(unit) => {
            enc.u8(4);
            enc.u32(unit);
        }
        Intent::AcceptHandoff(unit) => {
            enc.u8(5);
            enc.u32(unit);
        }
        Intent::TakeHandoff(unit) => {
            enc.u8(6);
            enc.u32(unit);
        }
        Intent::CancelHandoff(unit) => {
            enc.u8(7);
            enc.u32(unit);
        }
        Intent::UndoLast => enc.u8(8),
        Intent::RequestPointOut(unit) => {
            enc.u8(9);
            enc.u32(unit);
        }
        Intent::ApprovePointOut(unit) => {
            enc.u8(10);
            enc.u32(unit);
        }
        Intent::RefusePointOut(unit) => {
            enc.u8(11);
            enc.u32(unit);
        }
        Intent::CancelPointOut(unit) => {
            enc.u8(12);
            enc.u32(unit);
        }
    }
}

pub(crate) fn decode_intent(dec: &mut Dec<'_>) -> Result<Intent, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => Intent::SetAssignedAltitude(dec.i32()?),
        1 => Intent::ClearAssignedAltitude,
        2 => Intent::SetInterimAltitude(dec.i32()?),
        3 => Intent::ClearInterimAltitude,
        4 => Intent::OfferHandoff(dec.u32()?),
        5 => Intent::AcceptHandoff(dec.u32()?),
        6 => Intent::TakeHandoff(dec.u32()?),
        7 => Intent::CancelHandoff(dec.u32()?),
        8 => Intent::UndoLast,
        9 => Intent::RequestPointOut(dec.u32()?),
        10 => Intent::ApprovePointOut(dec.u32()?),
        11 => Intent::RefusePointOut(dec.u32()?),
        12 => Intent::CancelPointOut(dec.u32()?),
        _ => return Err(CodecError::UnknownTag("intent", tag)),
    })
}

pub(crate) fn encode_accuracy(enc: &mut Enc, accuracy: &PositionAccuracy) {
    enc.u32(accuracy.pos_sigma_mm);
    enc.u32(accuracy.vel_sigma_mmps);
    enc.u32(accuracy.vel_lag_ms);
    enc.bool(accuracy.has_velocity);
    // One byte, as before: bit 0 is the low-quality flag and the bits above are the source kind, so
    // a report of direct ADS-B is encoded exactly as it was before kinds existed.
    enc.u8(u8::from(accuracy.low_quality) | ((accuracy.kind.index() as u8) << 1));
}

pub(crate) fn decode_accuracy(dec: &mut Dec<'_>) -> Result<PositionAccuracy, CodecError> {
    let pos_sigma_mm = dec.u32()?;
    let vel_sigma_mmps = dec.u32()?;
    let vel_lag_ms = dec.u32()?;
    let has_velocity = dec.bool()?;
    // Bit 0 is the low-quality flag, the bits above are the source kind (see `encode_accuracy`).
    let flags = dec.u8()?;
    let kind = ReportKind::from_index(flags >> 1)
        .ok_or(CodecError::UnknownTag("source kind", flags >> 1))?;
    Ok(PositionAccuracy {
        pos_sigma_mm,
        vel_sigma_mmps,
        vel_lag_ms,
        has_velocity,
        low_quality: flags & 1 != 0,
        kind,
    })
}

fn encode_position(enc: &mut Enc, kind: &EventKind) {
    let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps,
        north_mmps,
        vertical_rate_fpm,
        track_callsign,
        accuracy,
        squawk,
    } = *kind
    else {
        return;
    };
    enc.i32(latitude_e7);
    enc.i32(longitude_e7);
    enc.opt_i32(altitude_ft);
    enc.i32(east_mmps);
    enc.i32(north_mmps);
    enc.opt_i32(vertical_rate_fpm);
    enc.bool(track_callsign.is_some());
    enc.raw(&track_callsign.unwrap_or([0; 8]));
    encode_accuracy(enc, &accuracy);
    enc.bool(squawk.is_some());
    enc.u16(squawk.unwrap_or(0));
}

fn decode_position(dec: &mut Dec<'_>) -> Result<EventKind, CodecError> {
    let latitude_e7 = dec.i32()?;
    let longitude_e7 = dec.i32()?;
    let altitude_ft = dec.opt_i32()?;
    let east_mmps = dec.i32()?;
    let north_mmps = dec.i32()?;
    let vertical_rate_fpm = dec.opt_i32()?;
    let has_callsign = dec.bool()?;
    let callsign: [u8; 8] = dec.arr()?;
    let accuracy = decode_accuracy(dec)?;
    let has_squawk = dec.bool()?;
    let squawk = dec.u16()?;
    Ok(EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps,
        north_mmps,
        vertical_rate_fpm,
        track_callsign: has_callsign.then_some(callsign),
        accuracy,
        squawk: has_squawk.then_some(squawk),
    })
}

fn encode_route(enc: &mut Enc, kind: &EventKind, texts: &RouteTexts) -> Result<(), CodecError> {
    match *kind {
        EventKind::Route {
            plan_id,
            meter_fix,
            fix_count,
            fixes,
        } => {
            enc.u8(5);
            enc.raw(&plan_id);
            enc.raw(&meter_fix);
            enc.u8(fix_count);
            for fix in &fixes {
                enc.raw(&fix.name);
                enc.raw(&fix.region);
                enc.i32(fix.latitude_e7);
                enc.i32(fix.longitude_e7);
            }
        }
        EventKind::FiledRoute {
            plan_id,
            meter_fix,
            text,
            requested_altitude_ft,
        } => {
            enc.u8(6);
            enc.raw(&plan_id);
            enc.raw(&meter_fix);
            enc.u16(text.len);
            encode_text(enc, texts, text)?;
            enc.i32(requested_altitude_ft);
        }
        EventKind::ActiveCursor {
            plan_id,
            route_payload_sha256,
            fix,
        } => {
            enc.u8(7);
            enc.raw(&plan_id);
            enc.raw(&route_payload_sha256);
            enc.u16(fix.len);
            encode_text(enc, texts, fix)?;
        }
        _ => {}
    }
    Ok(())
}

fn decode_route(dec: &mut Dec<'_>) -> Result<EventKind, CodecError> {
    let plan_id = dec.arr()?;
    let meter_fix: [u8; MAX_LABEL_BYTES] = dec.arr()?;
    let fix_count = dec.u8()?;
    let mut fixes = [RouteFixInput {
        name: [0; 8],
        region: [0; 4],
        latitude_e7: 0,
        longitude_e7: 0,
    }; MAX_ROUTE_FIXES];
    for fix in &mut fixes {
        *fix = RouteFixInput {
            name: dec.arr()?,
            region: dec.arr()?,
            latitude_e7: dec.i32()?,
            longitude_e7: dec.i32()?,
        };
    }
    Ok(EventKind::Route {
        plan_id,
        meter_fix,
        fix_count,
        fixes,
    })
}

/// The wire carries a route text as its length and then a zero-padded field of
/// `MAX_FILED_ROUTE_BYTES` (the format of the fixed-size event), so the bytes are written as they
/// were; the in-memory event holds the text once, in the batch's store.
fn encode_text(
    enc: &mut Enc,
    texts: &RouteTexts,
    reference: RouteTextRef,
) -> Result<(), CodecError> {
    let bytes = texts
        .get(reference)
        .ok_or(CodecError::BadValue("route text not in the batch"))?;
    enc.raw(bytes);
    for _ in bytes.len()..MAX_FILED_ROUTE_BYTES {
        enc.u8(0);
    }
    Ok(())
}

/// Reads the length and the padded field, keeps the text in `texts` and returns its place. A
/// length over the field is refused.
fn decode_text(
    dec: &mut Dec<'_>,
    texts: &mut RouteTexts,
    len: u16,
) -> Result<RouteTextRef, CodecError> {
    let field: [u8; MAX_FILED_ROUTE_BYTES] = dec.arr()?;
    let used = field
        .get(..usize::from(len))
        .ok_or(CodecError::BadValue("route text length"))?;
    texts
        .push(used)
        .map_err(|_| CodecError::BadValue("route text store full"))
}

fn decode_text_kinds(
    dec: &mut Dec<'_>,
    tag: u8,
    texts: &mut RouteTexts,
) -> Result<EventKind, CodecError> {
    let plan_id = dec.arr()?;
    if tag == 6 {
        let meter_fix: [u8; MAX_LABEL_BYTES] = dec.arr()?;
        let text_len = dec.u16()?;
        let text = decode_text(dec, texts, text_len)?;
        let requested_altitude_ft = dec.i32()?;
        return Ok(EventKind::FiledRoute {
            plan_id,
            meter_fix,
            text,
            requested_altitude_ft,
        });
    }
    let route_payload_sha256 = dec.arr()?;
    let fix_len = dec.u16()?;
    let fix = decode_text(dec, texts, fix_len)?;
    Ok(EventKind::ActiveCursor {
        plan_id,
        route_payload_sha256,
        fix,
    })
}

fn encode_kind(enc: &mut Enc, kind: &EventKind, texts: &RouteTexts) -> Result<(), CodecError> {
    match kind {
        EventKind::Position { .. } => {
            enc.u8(0);
            encode_position(enc, kind);
        }
        EventKind::Ground => enc.u8(1),
        EventKind::GroundUnknown => enc.u8(2),
        EventKind::Flight(op) => {
            enc.u8(3);
            encode_flight_op(enc, op);
        }
        EventKind::Operator(command) => {
            enc.u8(4);
            enc.raw(&command.plan_id);
            enc.u32(command.target_generation);
            enc.u32(command.view_sequence);
            enc.u32(command.actor_unit);
            encode_intent(enc, &command.intent);
        }
        EventKind::Route { .. } | EventKind::FiledRoute { .. } | EventKind::ActiveCursor { .. } => {
            encode_route(enc, kind, texts)?;
        }
        EventKind::FeedState { available, reason } => {
            enc.u8(8);
            enc.bool(*available);
            enc.u8(*reason);
        }
        EventKind::EmergencyStatus { status } => {
            enc.u8(9);
            enc.u8(*status);
        }
    }
    Ok(())
}

fn decode_kind(dec: &mut Dec<'_>, texts: &mut RouteTexts) -> Result<EventKind, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => decode_position(dec)?,
        1 => EventKind::Ground,
        2 => EventKind::GroundUnknown,
        3 => EventKind::Flight(decode_flight_op(dec)?),
        4 => EventKind::Operator(OperatorCommand {
            plan_id: dec.arr()?,
            target_generation: dec.u32()?,
            view_sequence: dec.u32()?,
            actor_unit: dec.u32()?,
            intent: decode_intent(dec)?,
        }),
        5 => decode_route(dec)?,
        6 | 7 => decode_text_kinds(dec, tag, texts)?,
        8 => EventKind::FeedState {
            available: dec.bool()?,
            reason: dec.u8()?,
        },
        9 => {
            let status = dec.u8()?;
            if status > crate::input::MAX_EMERGENCY_STATUS {
                return Err(CodecError::UnknownTag("emergency status", status));
            }
            EventKind::EmergencyStatus { status }
        }
        _ => return Err(CodecError::UnknownTag("event kind", tag)),
    })
}

fn source_tag(source: SourceKind) -> u8 {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

fn source_from(tag: u8) -> Result<SourceKind, CodecError> {
    Ok(match tag {
        0 => SourceKind::Surveillance,
        1 => SourceKind::Flight,
        2 => SourceKind::Route,
        3 => SourceKind::Weather,
        4 => SourceKind::Adaptation,
        _ => return Err(CodecError::UnknownTag("source", tag)),
    })
}

/// `texts` holds the text of a filed route or an active cursor, which the event refers to.
pub fn encode_event(
    enc: &mut Enc,
    event: &NormalizedEvent,
    texts: &RouteTexts,
) -> Result<(), CodecError> {
    enc.i64(event.input_receipt_ns);
    enc.i64(event.receipt_ns);
    enc.i64(event.source_ns);
    enc.u64(event.sequence);
    enc.bool(event.source_message_id.is_some());
    enc.u64(event.source_message_id.unwrap_or(0));
    enc.u8(source_tag(event.source));
    enc.u128(event.identity.flight_gufi);
    enc.u32(event.identity.aircraft_address);
    enc.raw(&event.centre);
    encode_kind(enc, &event.kind, texts)
}

/// The text of a filed route or an active cursor is kept in `texts`, where the event's reference
/// names it.
pub fn decode_event(
    dec: &mut Dec<'_>,
    texts: &mut RouteTexts,
) -> Result<NormalizedEvent, CodecError> {
    let input_receipt_ns = dec.i64()?;
    let receipt_ns = dec.i64()?;
    let source_ns = dec.i64()?;
    let sequence = dec.u64()?;
    let has_message = dec.bool()?;
    let message = dec.u64()?;
    let source = source_from(dec.u8()?)?;
    let identity = Identity {
        flight_gufi: dec.u128()?,
        aircraft_address: dec.u32()?,
    };
    let centre = dec.arr()?;
    Ok(NormalizedEvent {
        input_receipt_ns,
        receipt_ns,
        source_ns,
        sequence,
        source_message_id: has_message.then_some(message),
        source,
        identity,
        centre,
        kind: decode_kind(dec, texts)?,
    })
}

pub fn encode_batch(enc: &mut Enc, batch: &ReceiptBatch) -> Result<(), CodecError> {
    enc.i64(batch.receipt_ns);
    enc.u64(batch.source_clock_regressions);
    let count = u32::try_from(batch.events.len()).map_err(|_| CodecError::BadValue("count"))?;
    enc.u32(count);
    for event in &batch.events {
        encode_event(enc, event, &batch.route_text)?;
    }
    Ok(())
}

/// `max_events` bounds the allocation a corrupt count could ask for.
pub fn decode_batch(dec: &mut Dec<'_>, max_events: usize) -> Result<ReceiptBatch, CodecError> {
    let receipt_ns = dec.i64()?;
    let source_clock_regressions = dec.u64()?;
    let count = usize::try_from(dec.u32()?).map_err(|_| CodecError::BadValue("count"))?;
    if count > max_events {
        return Err(CodecError::BadValue("event count over bound"));
    }
    let mut events = Vec::new();
    let mut route_text = RouteTexts::new();
    for _ in 0..count {
        events.push(decode_event(dec, &mut route_text)?);
    }
    Ok(ReceiptBatch {
        receipt_ns,
        source_clock_regressions,
        events,
        route_text,
    })
}
