//! Binary forms of the session's non-event inputs (shell): performance envelopes, alert-control
//! commands, controller-tool commands and set-aside rows. Same rules as
//! [`crate::input_log_codec`]: lossless, bounds-checked, unknown tags refused.

use crate::alert_control::{AlertControlCommand, AlertControlKind, AlertControlRequest};
use crate::emergency_marks::{Detail, DetailField, DetailText, TypeName};
use crate::holds::{HoldCommand, HoldFields, HoldRequest};
use crate::input::InputError;
use crate::input_log::LogInput;
use crate::input_log_codec::{decode_key, encode_key, CodecError, Dec, Enc};
use crate::liveview::{ViewCommand, ViewRequest};
use crate::sectors::legacy::{statement_decode, statement_encode, why_code, why_of};
use crate::sectors::Source;
use crate::sectors::{SectorCommand, SectorRequest};
use crate::signin::{Preferences, SignInCommand, SignInRequest};
use crate::sua::{SuaCommand, SuaRequest, SuaStatus};
use crate::track_control::{TrackCommand, TrackOp};
use oa_audit_core::Role;
use oa_display::core::ctl_tools::{Anchor, CtlCommand, CtlKind};
use oa_flight::trajectory::{FlightKey, PerformanceEnvelope, PerformanceSource, PerformanceStatus};
use oa_hold::{Efc, Leg, Turn};
use oa_safety::inhibit::{GroupSuppressPurpose, TrackCase};

/// Most members or vertices one alert-control command may carry in the log.
const MAX_LIST: usize = 1024;
/// Longest operator reason the command accepts (32) with room; the log refuses more.
const MAX_REASON: usize = 64;

fn put_count(enc: &mut Enc, count: usize) -> Result<(), CodecError> {
    enc.u32(u32::try_from(count).map_err(|_| CodecError::BadValue("count"))?);
    Ok(())
}

fn get_count(dec: &mut Dec<'_>, max: usize) -> Result<usize, CodecError> {
    let count = usize::try_from(dec.u32()?).map_err(|_| CodecError::BadValue("count"))?;
    if count > max {
        return Err(CodecError::BadValue("list length over bound"));
    }
    Ok(count)
}

pub fn encode_envelopes(enc: &mut Enc, rows: &[PerformanceEnvelope]) -> Result<(), CodecError> {
    put_count(enc, rows.len())?;
    for row in rows {
        enc.raw(&row.key.gufi);
        enc.u32(row.key.aircraft_address);
        enc.raw(&row.key.centre);
        enc.raw(&row.key.plan_id);
        enc.raw(&row.reserved_key_align);
        enc.i64(row.source_ms);
        enc.i64(row.available_ms);
        enc.u64(row.message_id);
        enc.i64(row.max_age_ms);
        enc.u32(row.max_climb_fpm);
        enc.u32(row.max_descent_fpm);
        enc.u32(row.max_groundspeed_mmps);
        enc.u32(row.reserved_speed_cap);
        enc.u8(match row.source {
            PerformanceSource::Measured => 0,
            PerformanceSource::EmpiricalModel => 1,
            PerformanceSource::Unavailable => 255,
        });
        enc.u8(match row.status {
            PerformanceStatus::Valid => 0,
            PerformanceStatus::Contradictory => 1,
        });
        enc.raw(&row.reserved);
    }
    Ok(())
}

pub fn decode_envelopes(
    dec: &mut Dec<'_>,
    max_rows: usize,
) -> Result<Vec<PerformanceEnvelope>, CodecError> {
    let count = get_count(dec, max_rows)?;
    let mut rows = Vec::new();
    for _ in 0..count {
        let key = FlightKey {
            gufi: dec.arr()?,
            aircraft_address: dec.u32()?,
            centre: dec.arr()?,
            plan_id: dec.arr()?,
        };
        let reserved_key_align = dec.arr()?;
        let source_ms = dec.i64()?;
        let available_ms = dec.i64()?;
        let message_id = dec.u64()?;
        let max_age_ms = dec.i64()?;
        let max_climb_fpm = dec.u32()?;
        let max_descent_fpm = dec.u32()?;
        let max_groundspeed_mmps = dec.u32()?;
        let reserved_speed_cap = dec.u32()?;
        let source = match dec.u8()? {
            0 => PerformanceSource::Measured,
            1 => PerformanceSource::EmpiricalModel,
            255 => PerformanceSource::Unavailable,
            tag => return Err(CodecError::UnknownTag("performance source", tag)),
        };
        let status = match dec.u8()? {
            0 => PerformanceStatus::Valid,
            1 => PerformanceStatus::Contradictory,
            tag => return Err(CodecError::UnknownTag("performance status", tag)),
        };
        rows.push(PerformanceEnvelope {
            key,
            reserved_key_align,
            source_ms,
            available_ms,
            message_id,
            max_age_ms,
            max_climb_fpm,
            max_descent_fpm,
            max_groundspeed_mmps,
            reserved_speed_cap,
            source,
            status,
            reserved: dec.arr()?,
        });
    }
    Ok(rows)
}

fn kind_tag(kind: AlertControlKind) -> u8 {
    match kind {
        AlertControlKind::Pair => 0,
        AlertControlKind::Group => 1,
        AlertControlKind::Area => 2,
        AlertControlKind::Terrain => 3,
        AlertControlKind::TerrainAircraft => 4,
        AlertControlKind::TerrainAll => 5,
        AlertControlKind::Emergency => 6,
        AlertControlKind::EmergencyMark => 7,
    }
}

fn kind_from(tag: u8) -> Result<AlertControlKind, CodecError> {
    Ok(match tag {
        0 => AlertControlKind::Pair,
        1 => AlertControlKind::Group,
        2 => AlertControlKind::Area,
        3 => AlertControlKind::Terrain,
        4 => AlertControlKind::TerrainAircraft,
        5 => AlertControlKind::TerrainAll,
        6 => AlertControlKind::Emergency,
        7 => AlertControlKind::EmergencyMark,
        _ => return Err(CodecError::UnknownTag("control kind", tag)),
    })
}

/// One detail of an emergency: its field, then its value.
fn encode_detail(enc: &mut Enc, detail: &Detail) {
    let text = |enc: &mut Enc, field: u8, text: &DetailText| {
        enc.u8(field);
        // At most `DETAIL_TEXT_MAX`, 32.
        enc.u8(u8::try_from(text.as_bytes().len()).unwrap_or(0));
        enc.raw(text.as_bytes());
    };
    match detail {
        Detail::Nature(t) => text(enc, 0, t),
        Detail::Wishes(t) => text(enc, 1, t),
        Detail::FuelMinutes(v) => {
            enc.u8(2);
            enc.u32(*v);
        }
        Detail::Persons(v) => {
            enc.u8(3);
            enc.u32(*v);
        }
        Detail::Type(name) => {
            enc.u8(4);
            // At most 4.
            enc.u8(u8::try_from(name.as_str().len()).unwrap_or(0));
            enc.raw(name.as_str().as_bytes());
        }
    }
}

fn decode_detail(dec: &mut Dec<'_>) -> Result<Detail, CodecError> {
    let text = |dec: &mut Dec<'_>| -> Result<DetailText, CodecError> {
        let mut bytes = Vec::new();
        for _ in 0..dec.u8()? {
            bytes.push(dec.u8()?);
        }
        DetailText::new(&bytes).ok_or(CodecError::BadValue("emergency text"))
    };
    Ok(match dec.u8()? {
        0 => Detail::Nature(text(dec)?),
        1 => Detail::Wishes(text(dec)?),
        2 => Detail::FuelMinutes(dec.u32()?),
        3 => Detail::Persons(dec.u32()?),
        4 => {
            let len = usize::from(dec.u8()?);
            let mut bytes = Vec::with_capacity(len.min(4));
            for _ in 0..len.min(4) {
                bytes.push(dec.u8()?);
            }
            Detail::Type(
                TypeName::new(&bytes)
                    .filter(|_| len <= 4)
                    .ok_or(CodecError::BadValue("emergency aircraft type"))?,
            )
        }
        other => return Err(CodecError::UnknownTag("emergency detail", other)),
    })
}

fn encode_request(enc: &mut Enc, request: &AlertControlRequest) -> Result<(), CodecError> {
    match request {
        AlertControlRequest::PairSuppress {
            addr_a,
            addr_b,
            duration_ns,
        } => {
            enc.u8(0);
            enc.u32(*addr_a);
            enc.u32(*addr_b);
            enc.i64(*duration_ns);
        }
        AlertControlRequest::GroupSuppress {
            members,
            purpose,
            duration_ns,
        } => {
            enc.u8(1);
            put_count(enc, members.len())?;
            members.iter().for_each(|member| enc.u32(*member));
            enc.u8(match purpose {
                GroupSuppressPurpose::MilitarySpecialOperation => 1,
                GroupSuppressPurpose::Other => 255,
            });
            enc.i64(*duration_ns);
        }
        AlertControlRequest::AreaInhibit {
            vertices,
            alt_low_ft,
            alt_high_ft,
            duration_ns,
        } => {
            enc.u8(2);
            put_count(enc, vertices.len())?;
            for (lat, lon) in vertices {
                enc.i32(*lat);
                enc.i32(*lon);
            }
            enc.i32(*alt_low_ft);
            enc.i32(*alt_high_ft);
            enc.i64(*duration_ns);
        }
        // Tag 4 was the terrain inhibit of a free-form area; a log of it is refused.
        AlertControlRequest::TerrainVolume { volume } => {
            enc.u8(5);
            enc.u32(*volume);
        }
        AlertControlRequest::TerrainAircraft { addr, case } => {
            enc.u8(6);
            enc.u32(*addr);
            enc.u8(case.tag());
        }
        AlertControlRequest::TerrainAll => enc.u8(7),
        AlertControlRequest::EmergencyAcknowledge { addr, code } => {
            enc.u8(8);
            enc.u32(*addr);
            enc.u16(*code);
        }
        AlertControlRequest::EmergencyMark { key } => {
            enc.u8(9);
            enc.u32(*key);
        }
        AlertControlRequest::EmergencyEnd {
            id,
            selected,
            named,
        } => {
            enc.u8(10);
            enc.u32(*id);
            enc.u32(selected.unwrap_or(0));
            enc.raw(&named.unwrap_or([0; 8]));
        }
        AlertControlRequest::EmergencyDetail { id, detail } => {
            enc.u8(11);
            enc.u32(*id);
            encode_detail(enc, detail);
        }
        AlertControlRequest::EmergencyClear { id, field } => {
            enc.u8(12);
            enc.u32(*id);
            let at = DetailField::ALL.iter().position(|f| f == field);
            enc.u8(at.and_then(|at| u8::try_from(at).ok()).unwrap_or(0));
        }
        AlertControlRequest::EmergencyMove { id, key } => {
            enc.u8(13);
            enc.u32(*id);
            enc.u32(*key);
        }
        AlertControlRequest::EmergencyChecked { ids } => {
            enc.u8(14);
            enc.u8(u8::try_from(ids.len()).unwrap_or(u8::MAX));
            for id in ids.iter().take(usize::from(u8::MAX)) {
                enc.u32(*id);
            }
        }
        AlertControlRequest::EmergencyPassed { id, callsign } => {
            enc.u8(15);
            enc.u32(*id);
            enc.raw(callsign);
        }
        AlertControlRequest::EmergencyFlight { callsign, plan } => {
            enc.u8(16);
            for byte in callsign.iter().chain(plan) {
                enc.u8(*byte);
            }
        }
        AlertControlRequest::Remove { kind, id } => {
            enc.u8(3);
            enc.u8(kind_tag(*kind));
            enc.u32(*id);
        }
    }
    Ok(())
}

fn decode_request(dec: &mut Dec<'_>) -> Result<AlertControlRequest, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => AlertControlRequest::PairSuppress {
            addr_a: dec.u32()?,
            addr_b: dec.u32()?,
            duration_ns: dec.i64()?,
        },
        1 => {
            let count = get_count(dec, MAX_LIST)?;
            let mut members = Vec::new();
            for _ in 0..count {
                members.push(dec.u32()?);
            }
            let purpose = match dec.u8()? {
                1 => GroupSuppressPurpose::MilitarySpecialOperation,
                255 => GroupSuppressPurpose::Other,
                other => return Err(CodecError::UnknownTag("group purpose", other)),
            };
            AlertControlRequest::GroupSuppress {
                members,
                purpose,
                duration_ns: dec.i64()?,
            }
        }
        2 => {
            let count = get_count(dec, MAX_LIST)?;
            let mut vertices = Vec::new();
            for _ in 0..count {
                vertices.push((dec.i32()?, dec.i32()?));
            }
            AlertControlRequest::AreaInhibit {
                vertices,
                alt_low_ft: dec.i32()?,
                alt_high_ft: dec.i32()?,
                duration_ns: dec.i64()?,
            }
        }
        3 => AlertControlRequest::Remove {
            kind: kind_from(dec.u8()?)?,
            id: dec.u32()?,
        },
        5 => AlertControlRequest::TerrainVolume { volume: dec.u32()? },
        6 => AlertControlRequest::TerrainAircraft {
            addr: dec.u32()?,
            case: {
                let tag = dec.u8()?;
                TrackCase::from_tag(tag).ok_or(CodecError::UnknownTag("terrain case", tag))?
            },
        },
        7 => AlertControlRequest::TerrainAll,
        8 => AlertControlRequest::EmergencyAcknowledge {
            addr: dec.u32()?,
            code: dec.u16()?,
        },
        9 => AlertControlRequest::EmergencyMark { key: dec.u32()? },
        16 => {
            let mut callsign = [0; 8];
            for byte in &mut callsign {
                *byte = dec.u8()?;
            }
            let mut plan = [0; 12];
            for byte in &mut plan {
                *byte = dec.u8()?;
            }
            AlertControlRequest::EmergencyFlight { callsign, plan }
        }
        10 => {
            let id = dec.u32()?;
            let selected = Some(dec.u32()?).filter(|key| *key != 0);
            let mut name = [0; 8];
            for byte in &mut name {
                *byte = dec.u8()?;
            }
            AlertControlRequest::EmergencyEnd {
                id,
                selected,
                named: (name != [0; 8]).then_some(name),
            }
        }
        11 => AlertControlRequest::EmergencyDetail {
            id: dec.u32()?,
            detail: decode_detail(dec)?,
        },
        12 => AlertControlRequest::EmergencyClear {
            id: dec.u32()?,
            field: DetailField::ALL
                .get(usize::from(dec.u8()?))
                .copied()
                .ok_or(CodecError::BadValue("emergency detail"))?,
        },
        13 => AlertControlRequest::EmergencyMove {
            id: dec.u32()?,
            key: dec.u32()?,
        },
        14 => {
            let mut ids = Vec::new();
            for _ in 0..dec.u8()? {
                ids.push(dec.u32()?);
            }
            AlertControlRequest::EmergencyChecked { ids }
        }
        15 => AlertControlRequest::EmergencyPassed {
            id: dec.u32()?,
            callsign: dec.arr()?,
        },
        _ => return Err(CodecError::UnknownTag("control request", tag)),
    })
}

/// The role a command claims: 0 for no claim, else the registry's own number for the role.
fn role_tag(role: Option<Role>) -> u8 {
    match role {
        None => 0,
        Some(Role::Monitor) => 1,
        Some(Role::Operate) => 2,
        Some(Role::Configure) => 3,
    }
}

fn role_from(tag: u8) -> Result<Option<Role>, CodecError> {
    Ok(match tag {
        0 => None,
        1 => Some(Role::Monitor),
        2 => Some(Role::Operate),
        3 => Some(Role::Configure),
        _ => return Err(CodecError::UnknownTag("claimed role", tag)),
    })
}

pub fn encode_alert_command(
    enc: &mut Enc,
    command: &AlertControlCommand,
) -> Result<(), CodecError> {
    if command.reason.len() > MAX_REASON {
        return Err(CodecError::BadValue("control reason length"));
    }
    enc.u64(command.principal);
    enc.u64(command.time_ns);
    put_count(enc, command.reason.len())?;
    enc.raw(command.reason.as_bytes());
    enc.u8(role_tag(command.role));
    encode_request(enc, &command.request)
}

pub fn decode_alert_command(dec: &mut Dec<'_>) -> Result<AlertControlCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.u64()?;
    let len = get_count(dec, MAX_REASON)?;
    let reason = std::str::from_utf8(dec.rest(len)?)
        .map_err(|_| CodecError::BadValue("control reason"))?
        .to_owned();
    Ok(AlertControlCommand {
        principal,
        time_ns,
        reason,
        role: role_from(dec.u8()?)?,
        request: decode_request(dec)?,
    })
}

fn encode_hold_fields(enc: &mut Enc, fields: &HoldFields) {
    enc.raw(&fields.fix);
    enc.u16(fields.course_deg);
    enc.u8(match fields.turn {
        Turn::Right => 0,
        Turn::Left => 1,
    });
    match fields.leg {
        Leg::TimeS(seconds) => {
            enc.u8(0);
            enc.u16(seconds);
        }
        Leg::DistanceTenthNm(tenths) => {
            enc.u8(1);
            enc.u16(tenths);
        }
    }
    enc.bool(fields.altitude_ft.is_some());
    enc.i32(fields.altitude_ft.unwrap_or(0));
    match fields.efc {
        Efc::NotStated => {
            enc.u8(0);
            enc.i64(0);
        }
        Efc::At(ns) => {
            enc.u8(1);
            enc.i64(ns);
        }
    }
}

fn decode_hold_fields(dec: &mut Dec<'_>) -> Result<HoldFields, CodecError> {
    let fix = dec.arr()?;
    let course_deg = dec.u16()?;
    let turn = match dec.u8()? {
        0 => Turn::Right,
        1 => Turn::Left,
        tag => return Err(CodecError::UnknownTag("hold turn", tag)),
    };
    let leg = match dec.u8()? {
        0 => Leg::TimeS(dec.u16()?),
        1 => Leg::DistanceTenthNm(dec.u16()?),
        tag => return Err(CodecError::UnknownTag("hold leg", tag)),
    };
    let stated = dec.bool()?;
    let feet = dec.i32()?;
    if !stated && feet != 0 {
        return Err(CodecError::BadValue("hold altitude"));
    }
    let efc = match dec.u8()? {
        0 if dec.i64()? == 0 => Efc::NotStated,
        0 => return Err(CodecError::BadValue("hold efc")),
        1 => Efc::At(dec.i64()?),
        tag => return Err(CodecError::UnknownTag("hold efc", tag)),
    };
    Ok(HoldFields {
        fix,
        course_deg,
        turn,
        leg,
        altitude_ft: stated.then_some(feet),
        efc,
    })
}

pub fn encode_hold_command(enc: &mut Enc, command: &HoldCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    match &command.request {
        HoldRequest::Enter { flight, fields } => {
            enc.u8(0);
            encode_key(enc, flight);
            encode_hold_fields(enc, fields);
        }
        HoldRequest::Amend {
            flight,
            version,
            fields,
        } => {
            enc.u8(1);
            encode_key(enc, flight);
            enc.u64(*version);
            encode_hold_fields(enc, fields);
        }
        HoldRequest::ReviseEfc {
            flight,
            version,
            efc_ns,
        } => {
            enc.u8(2);
            encode_key(enc, flight);
            enc.u64(*version);
            enc.i64(*efc_ns);
        }
        HoldRequest::WithdrawEfc { flight, version } => {
            enc.u8(3);
            encode_key(enc, flight);
            enc.u64(*version);
        }
        HoldRequest::Cancel { flight, version } => {
            enc.u8(4);
            encode_key(enc, flight);
            enc.u64(*version);
        }
    }
}

pub fn decode_hold_command(dec: &mut Dec<'_>) -> Result<HoldCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let request = match dec.u8()? {
        0 => HoldRequest::Enter {
            flight: decode_key(dec)?,
            fields: decode_hold_fields(dec)?,
        },
        1 => HoldRequest::Amend {
            flight: decode_key(dec)?,
            version: dec.u64()?,
            fields: decode_hold_fields(dec)?,
        },
        2 => HoldRequest::ReviseEfc {
            flight: decode_key(dec)?,
            version: dec.u64()?,
            efc_ns: dec.i64()?,
        },
        3 => HoldRequest::WithdrawEfc {
            flight: decode_key(dec)?,
            version: dec.u64()?,
        },
        4 => HoldRequest::Cancel {
            flight: decode_key(dec)?,
            version: dec.u64()?,
        },
        tag => return Err(CodecError::UnknownTag("hold request", tag)),
    };
    Ok(HoldCommand {
        principal,
        time_ns,
        request,
    })
}

/// Most sectors one move may carry in the log: the library's own limit.
const MAX_LOG_MOVE_SECTORS: usize = oa_sector_plan::MAX_SECTORS;

pub fn encode_sector_command(enc: &mut Enc, command: &SectorCommand) -> Result<(), CodecError> {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    match &command.request {
        SectorRequest::Move {
            sectors,
            to,
            version,
        } => {
            if sectors.len() > MAX_LOG_MOVE_SECTORS {
                return Err(CodecError::BadValue("sector count"));
            }
            enc.u8(0);
            enc.u64(*version);
            enc.raw(to);
            enc.u16(
                u16::try_from(sectors.len()).map_err(|_| CodecError::BadValue("sector count"))?,
            );
            for sector in sectors {
                enc.raw(sector);
            }
        }
        SectorRequest::Undo { version } => {
            enc.u8(1);
            enc.u64(*version);
        }
        SectorRequest::Scope {
            position: Some(position),
        } => {
            enc.u8(2);
            enc.raw(position);
        }
        SectorRequest::Scope { position: None } => enc.u8(3),
        SectorRequest::Config { sha256 } => {
            enc.u8(4);
            enc.raw(sha256);
        }
        SectorRequest::Cutover => enc.u8(5),
        SectorRequest::Source { sector, to, accept } => {
            enc.u8(6);
            enc.raw(sector);
            enc.bool(*to == Source::OpenAtca);
            enc.usize(accept.len());
            accept.iter().for_each(|name| enc.raw(name));
        }
        SectorRequest::Legacy(statement) => {
            enc.u8(7);
            statement_encode(statement, enc);
        }
        SectorRequest::LegacyRefused { why, line } => {
            enc.u8(8);
            enc.u8(why_code(*why));
            enc.u32(*line);
        }
    }
    Ok(())
}

pub fn decode_sector_command(dec: &mut Dec<'_>) -> Result<SectorCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let request = match dec.u8()? {
        0 => {
            let version = dec.u64()?;
            let to = dec.arr()?;
            let count = usize::from(dec.u16()?);
            if count > MAX_LOG_MOVE_SECTORS {
                return Err(CodecError::BadValue("sector count"));
            }
            let mut sectors = Vec::with_capacity(count);
            for _ in 0..count {
                sectors.push(dec.arr()?);
            }
            SectorRequest::Move {
                sectors,
                to,
                version,
            }
        }
        1 => SectorRequest::Undo {
            version: dec.u64()?,
        },
        2 => SectorRequest::Scope {
            position: Some(dec.arr()?),
        },
        3 => SectorRequest::Scope { position: None },
        4 => SectorRequest::Config { sha256: dec.arr()? },
        5 => SectorRequest::Cutover,
        6 => {
            let sector = dec.arr()?;
            let to = match dec.bool()? {
                true => Source::OpenAtca,
                false => Source::Legacy,
            };
            let count = dec.usize()?;
            if count > oa_sector_plan::MAX_SECTORS {
                return Err(CodecError::BadValue("accept count"));
            }
            let accept = (0..count).map(|_| dec.arr()).collect::<Result<_, _>>()?;
            SectorRequest::Source { sector, to, accept }
        }
        7 => SectorRequest::Legacy(statement_decode(dec)?),
        8 => SectorRequest::LegacyRefused {
            why: why_of(dec.u8()?)?,
            line: dec.u32()?,
        },
        tag => return Err(CodecError::UnknownTag("sector request", tag)),
    };
    Ok(SectorCommand {
        principal,
        time_ns,
        request,
    })
}

fn encode_preferences(enc: &mut Enc, prefs: &Preferences) {
    enc.u8(u8::from(prefs.brightness_pct.is_some())
        | u8::from(prefs.profile.is_some()) << 1
        | u8::from(prefs.range_nm.is_some()) << 2
        | u8::from(prefs.centre.is_some()) << 3);
    enc.u8(prefs.brightness_pct.unwrap_or(0));
    let (pitch, distance) = prefs.profile.unwrap_or((0, 0));
    enc.u16(pitch);
    enc.u16(distance);
    enc.u16(prefs.range_nm.unwrap_or(0));
    let (lat, lon) = prefs.centre.unwrap_or((0, 0));
    enc.i32(lat);
    enc.i32(lon);
}

/// Preferences as written: a field absent has its bytes zero, so one reading has one writing.
fn decode_preferences(dec: &mut Dec<'_>) -> Result<Preferences, CodecError> {
    let present = dec.u8()?;
    if present > 0b1111 {
        return Err(CodecError::BadValue("preference fields"));
    }
    let (brightness, pitch, distance, range) = (dec.u8()?, dec.u16()?, dec.u16()?, dec.u16()?);
    let (lat, lon) = (dec.i32()?, dec.i32()?);
    let has = |bit: u8| present & (1 << bit) != 0;
    let zero = (has(0) || brightness == 0)
        && (has(1) || (pitch == 0 && distance == 0))
        && (has(2) || range == 0)
        && (has(3) || (lat == 0 && lon == 0));
    if !zero {
        return Err(CodecError::BadValue("preference bytes of an absent field"));
    }
    Ok(Preferences {
        brightness_pct: has(0).then_some(brightness),
        profile: has(1).then_some((pitch, distance)),
        range_nm: has(2).then_some(range),
        centre: has(3).then_some((lat, lon)),
    })
}

fn encode_restore(enc: &mut Enc, restore: &Option<Preferences>) {
    enc.bool(restore.is_some());
    encode_preferences(enc, &restore.unwrap_or_default());
}

fn decode_restore(dec: &mut Dec<'_>) -> Result<Option<Preferences>, CodecError> {
    let has = dec.bool()?;
    let prefs = decode_preferences(dec)?;
    if !has && prefs != Preferences::default() {
        return Err(CodecError::BadValue("restore bytes of an absent value"));
    }
    Ok(has.then_some(prefs))
}

/// Sign-in request tag 3 was an immediate relief in logs written before the offer and accept
/// (OA-FLT-067). It is never written again and never read: the accept takes the next free tag.
pub(crate) const SIGNIN_TAG_RETIRED_RELIEF: u8 = 3;
/// The tag of an accept of an offered relief.
pub(crate) const SIGNIN_TAG_RELIEF_ACCEPT: u8 = 6;

pub fn encode_signin_command(enc: &mut Enc, command: &SignInCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    match &command.request {
        SignInRequest::Config { sha256 } => {
            enc.u8(0);
            enc.raw(sha256);
        }
        SignInRequest::SignIn {
            controller,
            restore,
        } => {
            enc.u8(1);
            enc.raw(controller);
            encode_restore(enc, restore);
        }
        SignInRequest::SignOut => enc.u8(2),
        SignInRequest::ReliefOffer {
            incoming,
            brief_sha256,
        } => {
            enc.u8(4);
            enc.raw(incoming);
            enc.raw(brief_sha256);
        }
        SignInRequest::ReliefCancel => enc.u8(5),
        SignInRequest::ReliefAccept { incoming, restore } => {
            enc.u8(SIGNIN_TAG_RELIEF_ACCEPT);
            enc.raw(incoming);
            encode_restore(enc, restore);
        }
    }
}

pub fn decode_signin_command(dec: &mut Dec<'_>) -> Result<SignInCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let request = match dec.u8()? {
        0 => SignInRequest::Config { sha256: dec.arr()? },
        1 => SignInRequest::SignIn {
            controller: dec.arr()?,
            restore: decode_restore(dec)?,
        },
        2 => SignInRequest::SignOut,
        SIGNIN_TAG_RETIRED_RELIEF => {
            return Err(CodecError::RetiredTag(
                "sign-in request",
                SIGNIN_TAG_RETIRED_RELIEF,
            ))
        }
        4 => SignInRequest::ReliefOffer {
            incoming: dec.arr()?,
            brief_sha256: dec.arr()?,
        },
        5 => SignInRequest::ReliefCancel,
        SIGNIN_TAG_RELIEF_ACCEPT => SignInRequest::ReliefAccept {
            incoming: dec.arr()?,
            restore: decode_restore(dec)?,
        },
        tag => return Err(CodecError::UnknownTag("sign-in request", tag)),
    };
    Ok(SignInCommand {
        principal,
        time_ns,
        request,
    })
}

pub fn encode_view_command(enc: &mut Enc, command: &ViewCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    match &command.request {
        ViewRequest::Range { nm } => {
            enc.u8(0);
            enc.i32(*nm);
        }
        ViewRequest::RangeStep { inward } => {
            enc.u8(1);
            enc.bool(*inward);
        }
        ViewRequest::Centre { lat_e7, lon_e7 } => {
            enc.u8(2);
            enc.i32(*lat_e7);
            enc.i32(*lon_e7);
        }
        ViewRequest::CentreFix { ident } => {
            enc.u8(3);
            enc.raw(ident);
        }
        ViewRequest::CentreBy {
            north_cnm,
            east_cnm,
        } => {
            enc.u8(4);
            enc.i32(*north_cnm);
            enc.i32(*east_cnm);
        }
        ViewRequest::Profile {
            pitch_um,
            distance_mm,
        } => {
            enc.u8(5);
            enc.u16(*pitch_um);
            enc.u16(*distance_mm);
        }
    }
}

pub fn decode_view_command(dec: &mut Dec<'_>) -> Result<ViewCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let request = match dec.u8()? {
        0 => ViewRequest::Range { nm: dec.i32()? },
        1 => ViewRequest::RangeStep {
            inward: dec.bool()?,
        },
        2 => ViewRequest::Centre {
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        },
        3 => ViewRequest::CentreFix { ident: dec.arr()? },
        4 => ViewRequest::CentreBy {
            north_cnm: dec.i32()?,
            east_cnm: dec.i32()?,
        },
        5 => ViewRequest::Profile {
            pitch_um: dec.u16()?,
            distance_mm: dec.u16()?,
        },
        tag => return Err(CodecError::UnknownTag("view request", tag)),
    };
    Ok(ViewCommand {
        principal,
        time_ns,
        request,
    })
}

pub fn encode_sua_command(enc: &mut Enc, command: &SuaCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    enc.raw(&command.request.id);
    enc.u8(command.request.status.code());
}

pub fn decode_sua_command(dec: &mut Dec<'_>) -> Result<SuaCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let id = dec.arr()?;
    let status = SuaStatus::from_code(dec.u8()?).ok_or(CodecError::BadValue("sua status"))?;
    Ok(SuaCommand {
        principal,
        time_ns,
        request: SuaRequest { id, status },
    })
}

pub fn encode_track_command(enc: &mut Enc, command: &TrackCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    enc.u8(command.op.code());
    match command.op {
        TrackOp::StartAt { lat_e7, lon_e7 } => {
            enc.i32(lat_e7);
            enc.i32(lon_e7);
        }
        TrackOp::Area { id, on } => {
            enc.raw(&id);
            enc.u8(u8::from(on));
        }
        TrackOp::Coast {
            callsign,
            lat_e7,
            lon_e7,
            age_s,
            speed_kt,
        } => {
            enc.raw(&callsign);
            enc.i32(lat_e7);
            enc.i32(lon_e7);
            enc.u32(age_s);
            enc.u32(speed_kt);
        }
        TrackOp::Tag { callsign, key } => {
            enc.raw(&callsign);
            enc.u32(key);
        }
        TrackOp::TagAt {
            callsign,
            lat_e7,
            lon_e7,
        } => {
            enc.raw(&callsign);
            enc.i32(lat_e7);
            enc.i32(lon_e7);
        }
        TrackOp::Hold { delay_min: n }
        | TrackOp::ReleaseTime { minutes: n }
        | TrackOp::Void { minutes: n } => enc.u32(n),
        _ => {}
    }
    enc.u32(command.address);
    enc.raw(&command.gufi.to_le_bytes());
}

pub fn decode_track_command(dec: &mut Dec<'_>) -> Result<TrackCommand, CodecError> {
    let principal = dec.u64()?;
    let time_ns = dec.i64()?;
    let op = match dec.u8()? {
        1 => TrackOp::Start,
        2 => TrackOp::StartAt {
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        },
        3 => TrackOp::Drop,
        4 => TrackOp::Suspend,
        5 => TrackOp::Coast {
            callsign: dec.arr()?,
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
            age_s: dec.u32()?,
            speed_kt: dec.u32()?,
        },
        13 => TrackOp::Tag {
            callsign: dec.arr()?,
            key: dec.u32()?,
        },
        14 => TrackOp::TagAt {
            callsign: dec.arr()?,
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        },
        10 => TrackOp::Hold {
            delay_min: dec.u32()?,
        },
        11 => TrackOp::ReleaseTime {
            minutes: dec.u32()?,
        },
        12 => TrackOp::Void {
            minutes: dec.u32()?,
        },
        6 => TrackOp::Free,
        7 => TrackOp::Release,
        8 => TrackOp::Withdraw,
        9 => TrackOp::Area {
            id: dec.arr()?,
            on: match dec.u8()? {
                0 => false,
                1 => true,
                _ => return Err(CodecError::BadValue("track area state")),
            },
        },
        _ => return Err(CodecError::BadValue("track operation")),
    };
    let address = dec.u32()?;
    let gufi = u128::from_le_bytes(dec.arr()?);
    Ok(TrackCommand {
        principal,
        time_ns,
        op,
        address,
        gufi,
    })
}

fn encode_anchor(enc: &mut Enc, anchor: &Anchor) {
    match *anchor {
        Anchor::Target(address) => {
            enc.u8(0);
            enc.u32(address);
        }
        Anchor::Point { lat_e7, lon_e7 } => {
            enc.u8(1);
            enc.i32(lat_e7);
            enc.i32(lon_e7);
        }
    }
}

fn decode_anchor(dec: &mut Dec<'_>) -> Result<Anchor, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => Anchor::Target(dec.u32()?),
        1 => Anchor::Point {
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        },
        _ => return Err(CodecError::UnknownTag("anchor", tag)),
    })
}

fn ctl_kind_tag(kind: CtlKind) -> u8 {
    match kind {
        CtlKind::Lines => 0,
        CtlKind::Halos => 1,
        CtlKind::Seps => 2,
        CtlKind::Looks => 3,
        CtlKind::All => 4,
    }
}

pub fn encode_ctl(enc: &mut Enc, command: &CtlCommand) {
    match *command {
        CtlCommand::Line(from, to) => {
            enc.u8(0);
            encode_anchor(enc, &from);
            encode_anchor(enc, &to);
        }
        CtlCommand::Halo(address, tenths) => {
            enc.u8(1);
            enc.u32(address);
            enc.u16(tenths);
        }
        CtlCommand::Sep(a, b) => {
            enc.u8(2);
            enc.u32(a);
            enc.u32(b);
        }
        CtlCommand::Trail(n) => {
            enc.u8(3);
            enc.u8(n);
        }
        CtlCommand::Look(sector) => {
            enc.u8(4);
            enc.raw(&sector);
        }
        CtlCommand::Clear(kind) => {
            enc.u8(5);
            enc.u8(ctl_kind_tag(kind));
        }
    }
}

pub fn decode_ctl(dec: &mut Dec<'_>) -> Result<CtlCommand, CodecError> {
    let tag = dec.u8()?;
    Ok(match tag {
        0 => CtlCommand::Line(decode_anchor(dec)?, decode_anchor(dec)?),
        1 => CtlCommand::Halo(dec.u32()?, dec.u16()?),
        2 => CtlCommand::Sep(dec.u32()?, dec.u32()?),
        3 => CtlCommand::Trail(dec.u8()?),
        4 => CtlCommand::Look(dec.arr()?),
        5 => CtlCommand::Clear(match dec.u8()? {
            0 => CtlKind::Lines,
            1 => CtlKind::Halos,
            2 => CtlKind::Seps,
            3 => CtlKind::Looks,
            4 => CtlKind::All,
            other => return Err(CodecError::UnknownTag("tool kind", other)),
        }),
        _ => return Err(CodecError::UnknownTag("tool command", tag)),
    })
}

const INPUT_ERRORS: [InputError; 21] = [
    InputError::RowTooLong,
    InputError::BadFieldCount,
    InputError::BadVersion,
    InputError::UnknownSource,
    InputError::UnknownEvent,
    InputError::InvalidInteger,
    InputError::InvalidHex,
    InputError::EmptyIdentity,
    InputError::AddressOutOfRange,
    InputError::SourceAfterReceipt,
    InputError::InvalidCoordinate,
    InputError::InvalidCentre,
    InputError::InvalidLabel,
    InputError::TooManyFixes,
    InputError::InvalidOperation,
    InputError::InvalidFeedState,
    InputError::SourceEventMismatch,
    InputError::SealedTimestamp,
    InputError::RadarBadRow,
    InputError::RadarRowTooLong,
    InputError::NotUtf8,
];

pub fn encode_input_error(enc: &mut Enc, error: InputError) {
    let tag = INPUT_ERRORS
        .iter()
        .position(|candidate| *candidate == error)
        .unwrap_or(0);
    enc.u8(u8::try_from(tag).unwrap_or(0));
}

pub fn decode_input_error(dec: &mut Dec<'_>) -> Result<InputError, CodecError> {
    let tag = dec.u8()?;
    INPUT_ERRORS
        .get(usize::from(tag))
        .copied()
        .ok_or(CodecError::UnknownTag("input error", tag))
}

/// Writes a weather record and gives its kind; any other input writes nothing.
pub(crate) fn encode_weather(input: &LogInput, enc: &mut Enc) -> u8 {
    match input {
        LogInput::WeatherSetup(setup) => {
            enc.u8(match setup.mode {
                oa_wx::Mode::EnRoute => 1,
                oa_wx::Mode::Terminal => 2,
            });
            enc.u32(setup.stale_s);
            enc.u32(setup.max_cells);
            51
        }
        LogInput::WeatherFile(file) => {
            enc.u64(file.size);
            enc.raw(&file.sha256);
            enc.u8(u8::from(file.stored));
            52
        }
        LogInput::WeatherTrouble { trouble, on } => {
            enc.u8(*trouble as u8);
            enc.u8(u8::from(*on));
            53
        }
        _ => 0,
    }
}

/// The weather records (OA-WX-021): kind 51 the settings, kind 52 one file, kind 53 a trouble.
pub(crate) fn decode_weather(dec: &mut Dec<'_>, kind: u8) -> Result<LogInput, CodecError> {
    if kind == 51 {
        return Ok(LogInput::WeatherSetup(crate::weather::WeatherSetup {
            mode: match dec.u8()? {
                1 => oa_wx::Mode::EnRoute,
                2 => oa_wx::Mode::Terminal,
                _ => return Err(CodecError::BadValue("weather mode")),
            },
            stale_s: dec.u32()?,
            max_cells: dec.u32()?,
        }));
    }
    if kind == 53 {
        let trouble = dec.u8()?;
        let trouble = oa_wx::Trouble::ALL
            .into_iter()
            .find(|t| *t as u8 == trouble)
            .ok_or(CodecError::BadValue("weather trouble"))?;
        let on = flag(dec)?;
        return Ok(LogInput::WeatherTrouble { trouble, on });
    }
    let size = dec.u64()?;
    let sha256 = dec
        .rest(32)?
        .try_into()
        .map_err(|_| CodecError::BadValue("weather digest"))?;
    let stored = flag(dec)?;
    Ok(LogInput::WeatherFile(crate::weather::WeatherFile {
        size,
        sha256,
        stored,
    }))
}

/// A byte that is 0 or 1.
fn flag(dec: &mut Dec<'_>) -> Result<bool, CodecError> {
    match dec.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(CodecError::BadValue("weather flag")),
    }
}
