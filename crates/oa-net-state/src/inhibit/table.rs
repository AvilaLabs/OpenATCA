//! The inhibition table: how it is made empty, and as bytes. Slots past a list's length are not
//! written; a table read back holds them empty.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::terrain::{self, AdaptedVolume, FunctionInhibit};
use super::*;
use crate::net::NETS;

/// An empty table. The one allocation of the subsystem is the caller's, for the value itself
/// (about 200 KiB with all bounded logs/control tables): box it once at start.
pub fn inhibits_new() -> InhibitTable {
    InhibitTable {
        items: [EMPTY; INHIBIT_CAP],
        len: 0,
        next_id: 1,
        events: [EVENT_EMPTY; EVENT_CAP],
        events_len: 0,
        events_overflow: 0,
        suppressed: [SUPPRESSED_EMPTY; SUPPRESSED_CAP],
        suppressed_len: 0,
        suppressed_overflow: 0,
        suppressed_overflow_net: [0; NET_COUNT],
        pair_controls: [PAIR_SUPPRESSION_EMPTY; PAIR_SUPPRESS_CAP],
        pair_controls_len: 0,
        group_controls: [GROUP_SUPPRESSION_EMPTY; GROUP_SUPPRESS_CAP],
        group_controls_len: 0,
        tracks: [TRACK_EMPTY; TRACK_INHIBIT_CAP],
        tracks_len: 0,
        track_ends: TrackEnds {
            dropped: 0,
            status_ended: 0,
        },
        emergency_acks: [EMERGENCY_ACK_EMPTY; EMERGENCY_ACK_CAP],
        emergency_acks_len: 0,
        volumes: [terrain::VOLUME_EMPTY; MAX_ADAPTED_VOLUMES],
        volumes_len: 0,
        functions: [terrain::FUNCTION_EMPTY; NET_COUNT],
        refused_control: 0,
        control_work_refused: 0,
        refused_full: 0,
        refused_event_full: 0,
        refused_invalid: 0,
    }
}

/// Appends the first `len` rows of a list: their count, then each.
fn rows_encode<T: Copy>(enc: &mut Enc, rows: &[T], len: usize, one: impl Fn(&mut Enc, T)) {
    let held = rows.get(..len).unwrap_or(rows);
    enc.usize(held.len());
    for row in held {
        one(enc, *row);
    }
}

/// Reads a list into the first places of `into` and returns its length; more than `into` has
/// room for is refused as `field`.
fn rows_decode<'a, T>(
    dec: &mut Dec<'a>,
    into: &mut [T],
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<usize, CodecError> {
    let len = dec.len(into.len(), field)?;
    for row in into.iter_mut().take(len) {
        *row = one(dec)?;
    }
    Ok(len)
}

/// Appends the inhibition table: every inhibition, control and acknowledgment held, the logs and
/// the counters.
pub fn inhibit_table_encode(t: &InhibitTable, enc: &mut Enc) {
    let InhibitTable {
        items,
        len,
        next_id,
        events,
        events_len,
        events_overflow,
        suppressed,
        suppressed_len,
        suppressed_overflow,
        suppressed_overflow_net,
        pair_controls,
        pair_controls_len,
        group_controls,
        group_controls_len,
        tracks,
        tracks_len,
        track_ends,
        emergency_acks,
        emergency_acks_len,
        volumes,
        volumes_len,
        functions,
        refused_control,
        control_work_refused,
        refused_full,
        refused_event_full,
        refused_invalid,
    } = t;
    rows_encode(enc, items, *len, |e, i| inhibition_encode(&i, e));
    enc.u32(*next_id);
    rows_encode(enc, events, *events_len, |e, x| event_encode(&x, e));
    enc.u64(*events_overflow);
    rows_encode(enc, suppressed, *suppressed_len, |e, s| {
        suppressed_encode(&s, e)
    });
    enc.u64(*suppressed_overflow);
    for count in suppressed_overflow_net {
        enc.u64(*count);
    }
    rows_encode(enc, pair_controls, *pair_controls_len, |e, p| {
        pair_encode(&p, e)
    });
    rows_encode(enc, group_controls, *group_controls_len, |e, g| {
        group_encode(&g, e)
    });
    rows_encode(enc, tracks, *tracks_len, |e, i| track_encode(&i, e));
    let TrackEnds {
        dropped,
        status_ended,
    } = track_ends;
    enc.u64(*dropped);
    enc.u64(*status_ended);
    rows_encode(enc, emergency_acks, *emergency_acks_len, |e, a| {
        ack_encode(&a, e)
    });
    rows_encode(enc, volumes, *volumes_len, |e, v| volume_encode(&v, e));
    for function in functions {
        function_encode(function, enc);
    }
    enc.u32(*refused_control);
    enc.u64(*control_work_refused);
    enc.u32(*refused_full);
    enc.u32(*refused_event_full);
    enc.u32(*refused_invalid);
}

/// Reads what [`inhibit_table_encode`] wrote into an empty table ([`inhibits_new`]).
pub fn inhibit_table_decode(t: &mut InhibitTable, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    t.len = rows_decode(dec, &mut t.items, "inhibits.items", inhibition_decode)?;
    t.next_id = dec.u32()?;
    t.events_len = rows_decode(dec, &mut t.events, "inhibits.events", event_decode)?;
    t.events_overflow = dec.u64()?;
    let log = &mut t.suppressed;
    t.suppressed_len = rows_decode(dec, log, "inhibits.suppressed", suppressed_decode)?;
    t.suppressed_overflow = dec.u64()?;
    t.suppressed_overflow_net = dec.u64s()?;
    let pairs = &mut t.pair_controls;
    t.pair_controls_len = rows_decode(dec, pairs, "inhibits.pair_controls", pair_decode)?;
    let groups = &mut t.group_controls;
    t.group_controls_len = rows_decode(dec, groups, "inhibits.group_controls", group_decode)?;
    t.tracks_len = rows_decode(dec, &mut t.tracks, "inhibits.tracks", track_decode)?;
    t.track_ends = TrackEnds {
        dropped: dec.u64()?,
        status_ended: dec.u64()?,
    };
    let acks = &mut t.emergency_acks;
    t.emergency_acks_len = rows_decode(dec, acks, "inhibits.emergency_acks", ack_decode)?;
    t.volumes_len = rows_decode(dec, &mut t.volumes, "inhibits.volumes", volume_decode)?;
    for function in &mut t.functions {
        *function = function_decode(dec)?;
    }
    t.refused_control = dec.u32()?;
    t.control_work_refused = dec.u64()?;
    t.refused_full = dec.u32()?;
    t.refused_event_full = dec.u32()?;
    t.refused_invalid = dec.u32()?;
    Ok(())
}

fn net_decode(dec: &mut Dec<'_>) -> Result<NetId, CodecError> {
    let tag = dec.u8()?;
    NETS.get(usize::from(tag))
        .copied()
        .ok_or(CodecError::UnknownTag("inhibits.net", tag))
}

/// The tag of an event about the emergency codes; a net's tag is its number.
const EMERGENCY_SUBJECT: u8 = u8::MAX;

fn polygon_encode(p: &Polygon, enc: &mut Enc) {
    let Polygon { lat_e7, lon_e7, n } = p;
    for value in lat_e7.iter().chain(lon_e7) {
        enc.i32(*value);
    }
    enc.u8(*n);
}

fn polygon_decode(dec: &mut Dec<'_>) -> Result<Polygon, CodecError> {
    let mut polygon = POLYGON_EMPTY;
    for value in polygon.lat_e7.iter_mut().chain(&mut polygon.lon_e7) {
        *value = dec.i32()?;
    }
    polygon.n = dec.u8()?;
    let fits = usize::from(polygon.n) <= polygon.lat_e7.len();
    refuse_unless(fits, "inhibits.polygon")?;
    Ok(polygon)
}

fn inhibition_encode(i: &Inhibition, enc: &mut Enc) {
    let Inhibition {
        start_ns,
        end_ns,
        id,
        alt_low_ft,
        alt_high_ft,
        area,
        reason,
        author,
        net,
        volume,
    } = i;
    enc.i64(*start_ns);
    enc.i64(*end_ns);
    enc.u32(*id);
    enc.i32(*alt_low_ft);
    enc.i32(*alt_high_ft);
    polygon_encode(area, enc);
    enc.raw(reason);
    enc.raw(author);
    enc.u8(*net as u8);
    enc.u32(*volume);
}

fn inhibition_decode(dec: &mut Dec<'_>) -> Result<Inhibition, CodecError> {
    Ok(Inhibition {
        start_ns: dec.i64()?,
        end_ns: dec.i64()?,
        id: dec.u32()?,
        alt_low_ft: dec.i32()?,
        alt_high_ft: dec.i32()?,
        area: polygon_decode(dec)?,
        reason: dec.arr()?,
        author: dec.arr()?,
        net: net_decode(dec)?,
        volume: dec.u32()?,
    })
}

fn event_encode(event: &Event, enc: &mut Enc) {
    let Event {
        time_ns,
        id,
        kind,
        subject,
        by,
    } = event;
    enc.i64(*time_ns);
    enc.u32(*id);
    enc.u8(*kind as u8);
    enc.u8(match subject {
        Subject::Net(net) => *net as u8,
        Subject::EmergencyCode => EMERGENCY_SUBJECT,
    });
    enc.raw(by);
}

fn event_decode(dec: &mut Dec<'_>) -> Result<Event, CodecError> {
    Ok(Event {
        time_ns: dec.i64()?,
        id: dec.u32()?,
        kind: kind_decode(dec)?,
        subject: match dec.u8()? {
            EMERGENCY_SUBJECT => Subject::EmergencyCode,
            tag => Subject::Net(
                NETS.get(usize::from(tag))
                    .copied()
                    .ok_or(CodecError::UnknownTag("inhibits.subject", tag))?,
            ),
        },
        by: dec.arr()?,
    })
}

fn kind_decode(dec: &mut Dec<'_>) -> Result<EventKind, CodecError> {
    Ok(match dec.u8()? {
        0 => EventKind::Created,
        1 => EventKind::Expired,
        2 => EventKind::Removed,
        3 => EventKind::TrackDropped,
        4 => EventKind::StatusEnded,
        5 => EventKind::AlertEnded,
        tag => return Err(CodecError::UnknownTag("inhibits.event_kind", tag)),
    })
}

fn case_decode(dec: &mut Dec<'_>) -> Result<TrackCase, CodecError> {
    let tag = dec.u8()?;
    TrackCase::from_tag(tag).ok_or(CodecError::UnknownTag("inhibits.case", tag))
}

/// Appends the record of one track inhibition the sweep ended, which the caller holds until it
/// is on its audit chain.
pub fn track_ended_encode(end: &TrackEnded, enc: &mut Enc) {
    let TrackEnded {
        id,
        addr,
        net,
        case,
        author,
        why,
    } = end;
    enc.u32(*id);
    enc.u32(*addr);
    enc.u8(*net as u8);
    enc.u8(case.tag());
    enc.raw(author);
    enc.u8(*why as u8);
}

/// Reads what [`track_ended_encode`] wrote.
pub fn track_ended_decode(dec: &mut Dec<'_>) -> Result<TrackEnded, CodecError> {
    Ok(TrackEnded {
        id: dec.u32()?,
        addr: dec.u32()?,
        net: net_decode(dec)?,
        case: case_decode(dec)?,
        author: dec.arr()?,
        why: kind_decode(dec)?,
    })
}

/// Appends the record of one emergency acknowledgment the sweep ended.
pub fn emergency_ack_ended_encode(end: &EmergencyAckEnded, enc: &mut Enc) {
    let EmergencyAckEnded {
        id,
        addr,
        code,
        author,
        start_ns,
    } = end;
    enc.u32(*id);
    enc.u32(*addr);
    enc.u16(*code);
    enc.raw(author);
    enc.i64(*start_ns);
}

/// Reads what [`emergency_ack_ended_encode`] wrote.
pub fn emergency_ack_ended_decode(dec: &mut Dec<'_>) -> Result<EmergencyAckEnded, CodecError> {
    Ok(EmergencyAckEnded {
        id: dec.u32()?,
        addr: dec.u32()?,
        code: dec.u16()?,
        author: dec.arr()?,
        start_ns: dec.i64()?,
    })
}

fn suppressed_encode(s: &Suppressed, enc: &mut Enc) {
    let Suppressed {
        time_ns,
        alert_start_ns,
        inhibition_id,
        addr_a,
        addr_b,
        lat_e7,
        lon_e7,
        net,
        source,
    } = s;
    enc.i64(*time_ns);
    enc.i64(*alert_start_ns);
    enc.u32(*inhibition_id);
    enc.u32(*addr_a);
    enc.u32(*addr_b);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.u8(*net as u8);
    enc.u8(*source);
}

fn suppressed_decode(dec: &mut Dec<'_>) -> Result<Suppressed, CodecError> {
    Ok(Suppressed {
        time_ns: dec.i64()?,
        alert_start_ns: dec.i64()?,
        inhibition_id: dec.u32()?,
        addr_a: dec.u32()?,
        addr_b: dec.u32()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        net: net_decode(dec)?,
        source: dec.u8()?,
    })
}

fn pair_encode(p: &PairSuppression, enc: &mut Enc) {
    let PairSuppression {
        start_ns,
        end_ns,
        alert_start_ns,
        id,
        addr_a,
        addr_b,
        reason,
        author,
    } = p;
    enc.i64(*start_ns);
    enc.i64(*end_ns);
    enc.i64(*alert_start_ns);
    enc.u32(*id);
    enc.u32(*addr_a);
    enc.u32(*addr_b);
    enc.raw(reason);
    enc.raw(author);
}

fn pair_decode(dec: &mut Dec<'_>) -> Result<PairSuppression, CodecError> {
    Ok(PairSuppression {
        start_ns: dec.i64()?,
        end_ns: dec.i64()?,
        alert_start_ns: dec.i64()?,
        id: dec.u32()?,
        addr_a: dec.u32()?,
        addr_b: dec.u32()?,
        reason: dec.arr()?,
        author: dec.arr()?,
    })
}

fn group_encode(g: &GroupSuppression, enc: &mut Enc) {
    let GroupSuppression {
        start_ns,
        end_ns,
        id,
        member_count,
        members,
        reason,
        author,
    } = g;
    enc.i64(*start_ns);
    enc.i64(*end_ns);
    enc.u32(*id);
    enc.u8(*member_count);
    for member in members {
        enc.u32(*member);
    }
    enc.raw(reason);
    enc.raw(author);
}

fn group_decode(dec: &mut Dec<'_>) -> Result<GroupSuppression, CodecError> {
    let group = GroupSuppression {
        start_ns: dec.i64()?,
        end_ns: dec.i64()?,
        id: dec.u32()?,
        member_count: dec.u8()?,
        members: dec.u32s()?,
        reason: dec.arr()?,
        author: dec.arr()?,
    };
    let fits = usize::from(group.member_count) <= GROUP_TRACK_CAP;
    refuse_unless(fits, "inhibits.member_count")?;
    Ok(group)
}

fn track_encode(i: &TrackInhibit, enc: &mut Enc) {
    let TrackInhibit {
        start_ns,
        id,
        addr,
        reason,
        author,
        net,
        case,
        seen_active,
    } = i;
    enc.i64(*start_ns);
    enc.u32(*id);
    enc.u32(*addr);
    enc.raw(reason);
    enc.raw(author);
    enc.u8(*net as u8);
    enc.u8(case.tag());
    enc.bool(*seen_active);
}

fn track_decode(dec: &mut Dec<'_>) -> Result<TrackInhibit, CodecError> {
    Ok(TrackInhibit {
        start_ns: dec.i64()?,
        id: dec.u32()?,
        addr: dec.u32()?,
        reason: dec.arr()?,
        author: dec.arr()?,
        net: net_decode(dec)?,
        case: case_decode(dec)?,
        seen_active: dec.bool()?,
    })
}

fn ack_encode(a: &EmergencyAck, enc: &mut Enc) {
    let EmergencyAck {
        start_ns,
        id,
        addr,
        reason,
        author,
        code,
    } = a;
    enc.i64(*start_ns);
    enc.u32(*id);
    enc.u32(*addr);
    enc.raw(reason);
    enc.raw(author);
    enc.u16(*code);
}

fn ack_decode(dec: &mut Dec<'_>) -> Result<EmergencyAck, CodecError> {
    Ok(EmergencyAck {
        start_ns: dec.i64()?,
        id: dec.u32()?,
        addr: dec.u32()?,
        reason: dec.arr()?,
        author: dec.arr()?,
        code: dec.u16()?,
    })
}

fn volume_encode(v: &AdaptedVolume, enc: &mut Enc) {
    let AdaptedVolume {
        id,
        alt_low_ft,
        alt_high_ft,
        area,
    } = v;
    enc.u32(*id);
    enc.i32(*alt_low_ft);
    enc.i32(*alt_high_ft);
    polygon_encode(area, enc);
}

fn volume_decode(dec: &mut Dec<'_>) -> Result<AdaptedVolume, CodecError> {
    Ok(AdaptedVolume {
        id: dec.u32()?,
        alt_low_ft: dec.i32()?,
        alt_high_ft: dec.i32()?,
        area: polygon_decode(dec)?,
    })
}

fn function_encode(f: &FunctionInhibit, enc: &mut Enc) {
    let FunctionInhibit {
        start_ns,
        id,
        reason,
        author,
        net,
    } = f;
    enc.i64(*start_ns);
    enc.u32(*id);
    enc.raw(reason);
    enc.raw(author);
    enc.u8(*net as u8);
}

fn function_decode(dec: &mut Dec<'_>) -> Result<FunctionInhibit, CodecError> {
    Ok(FunctionInhibit {
        start_ns: dec.i64()?,
        id: dec.u32()?,
        reason: dec.arr()?,
        author: dec.arr()?,
        net: net_decode(dec)?,
    })
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
