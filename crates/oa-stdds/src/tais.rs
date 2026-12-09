//! The TAIS `TATrackAndFlightPlan` message: STARS terminal radar tracks, each with the flight
//! plan it is associated with. Pure functions (crate class shell).
//!
//! Structure (FAA FIXM-mediated STDDS data overview v2, section 2.3.4, which maps the native
//! message to FIXM): a root `TATrackAndFlightPlan` holding `src` (the producing TRACON, mapped
//! to `provenance@tracon`) and any number of `record`s, each with a `track` (`trackNum`,
//! `mrtTime`, `lat`, `lon`, `reportedAltitude`, `vx`, `vy`, `vVert`, `reportedBeaconCode`,
//! `acAddress`), a `flightPlan` (`acid`, `acType`, `assignedBeaconCode`, `requestedAltitude`,
//! `assignedAltitude` and equipment suffix since STDDS R6P2, `airport`, `runway`, `flightRules`,
//! `rawFlightRules` since R6P2, `ECID`, `sfpn`, `ptdTime`, `entryFix`, `exitFix`, `type`,
//! `status`, scratchpads, `delete`, `suspended`, `rnav`) and `enhancedData` (GUFIs). STDDS R6P2
//! publishes latitude and longitude from STARS AIG210 where present, otherwise computed from
//! the STARS Cartesian position by a point-of-tangency calculation; either way the published
//! position is geodetic, so no site-relative x/y is read here.
//!
//! Units, checked against the same aircraft's ADS-B on 9 Dec 2026 (README, "Units checked against
//! ADS-B", OA-STD-048). The FIXM mapping converts velocity from m/s to km/h, but the native
//! STDDS values are not m/s:
//! * `lat`, `lon`: WGS-84 decimal degrees, kept as 1e-7 degree. CHECKED.
//! * `mrtTime`: ISO-8601 UTC (`xs:dateTime` with `Z`), kept as Unix milliseconds. CHECKED.
//! * `reportedAltitude` and the plan altitudes: feet, not hundreds of feet. CHECKED for the
//!   reported altitude (always whole hundreds of feet); the plan altitudes are read the same way,
//!   not checked.
//! * `vx`, `vy`: KNOTS, east and north, kept as hundredths of a knot. CHECKED (speed equals the
//!   ADS-B ground speed, bearing equals the ADS-B track). `vxRaw`, `vyRaw` and `vVertRaw` are
//!   not read; their unit is unknown.
//! * `vVert`: feet per minute. CHECKED.
//! * `acAddress`: the 24-bit Mode S address as hexadecimal; `000000` is sent for none. CHECKED.
//! * beacon codes: four octal digits, kept as the digits read as a decimal number.
//! * `trackNum`: the STARS track number, decimal.
//!
//! `recSTARSTimestamp` is digits, read as milliseconds since midnight UTC; `recSAFAReceiptTime`
//! is ISO-8601. The receipt time minus the STARS time of day is the feed latency. On the first
//! recorded day that difference was under 100 ms for 99% of records, which the reading of the
//! STARS time as UTC milliseconds of day would give and a different epoch or unit would not.
//!
//! Values come from element text. An element may carry `r="1"` meaning the sender no longer
//! holds the value valid (documented for SMES, accepted here too): the field is absent and
//! counted, not an error.

use crate::kind::{children, in_message_ns, name_of, Kind};
use crate::walk::{
    elem_offset, prescan, refuse_half_pair, text_index, walk, Got, Sink, Slot, Spec, Val,
};
use crate::{FieldError, Limits, Stats, StdError};
use oa_xml::{Doc, ElemIx};

/// The fields of a TAIS record, in bit order of [`TaisRecord::present`] and friends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TaisField {
    TrackNum = 0,
    MrtTime,
    Lat,
    Lon,
    ReportedAltitude,
    Vx,
    Vy,
    VVert,
    ReportedBeacon,
    AcAddress,
    TrackStatus,
    Acid,
    AcType,
    AssignedBeacon,
    RequestedAltitude,
    AssignedAltitude,
    Airport,
    Runway,
    FlightRules,
    RawFlightRules,
    Ecid,
    Sfpn,
    PtdTime,
    EntryFix,
    ExitFix,
    PlanType,
    PlanStatus,
    TrackPseudo,
    TrackFrozen,
    TrackNew,
    TrackAdsb,
    RecType,
    RecSrc,
    RecStarsSrcId,
    RecStarsTimestamp,
    RecSafaReceiptTime,
    TrackCoast,
    PlanDelete,
    PlanSuspended,
}

/// Number of [`TaisField`] values.
pub const TAIS_FIELD_COUNT: usize = 39;

/// Field names, in order; the element path below `record` with the unit where it has one.
pub const TAIS_FIELD_NAMES: [&str; TAIS_FIELD_COUNT] = [
    "track/trackNum",
    "track/mrtTime",
    "track/lat",
    "track/lon",
    "track/reportedAltitude",
    "track/vx",
    "track/vy",
    "track/vVert",
    "track/reportedBeaconCode",
    "track/acAddress",
    "track/status",
    "flightPlan/acid",
    "flightPlan/acType",
    "flightPlan/assignedBeaconCode",
    "flightPlan/requestedAltitude",
    "flightPlan/assignedAltitude",
    "flightPlan/airport",
    "flightPlan/runway",
    "flightPlan/flightRules",
    "flightPlan/rawFlightRules",
    "flightPlan/ECID",
    "flightPlan/sfpn",
    "flightPlan/ptdTime",
    "flightPlan/entryFix",
    "flightPlan/exitFix",
    "flightPlan/type",
    "flightPlan/status",
    "track/pseudo",
    "track/frozen",
    "track/new",
    "track/adsb",
    "recType",
    "recSrc",
    "recSTARSSrcID",
    "recSTARSTimestamp",
    "recSAFAReceiptTime",
    "track/coast",
    "flightPlan/delete",
    "flightPlan/suspended",
];

const ALT: Val = Val::Int {
    lo: -2_000,
    hi: 100_000,
};
/// Knots in hundredths: 3,000 kt either way is far past any aircraft.
const VEL: Val = Val::Scaled {
    scale: 2,
    lo: -300_000,
    hi: 300_000,
};

/// Milliseconds in a day.
const MS_PER_DAY: i64 = 86_400_000;

const SPECS: [Spec; TAIS_FIELD_COUNT] = [
    Spec {
        path: &["track", "trackNum"],
        val: Val::Uint(6),
    },
    Spec {
        path: &["track", "mrtTime"],
        val: Val::TimeMs,
    },
    Spec {
        path: &["track", "lat"],
        val: Val::DegE7 { max_deg: 90 },
    },
    Spec {
        path: &["track", "lon"],
        val: Val::DegE7 { max_deg: 180 },
    },
    Spec {
        path: &["track", "reportedAltitude"],
        val: ALT,
    },
    Spec {
        path: &["track", "vx"],
        val: VEL,
    },
    Spec {
        path: &["track", "vy"],
        val: VEL,
    },
    Spec {
        path: &["track", "vVert"],
        val: Val::Int {
            lo: -30_000,
            hi: 30_000,
        },
    },
    Spec {
        path: &["track", "reportedBeaconCode"],
        val: Val::Beacon,
    },
    Spec {
        path: &["track", "acAddress"],
        val: Val::Hex24,
    },
    Spec {
        path: &["track", "status"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "acid"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "acType"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "assignedBeaconCode"],
        val: Val::Beacon,
    },
    Spec {
        path: &["flightPlan", "requestedAltitude"],
        val: ALT,
    },
    Spec {
        path: &["flightPlan", "assignedAltitude"],
        val: ALT,
    },
    Spec {
        path: &["flightPlan", "airport"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "runway"],
        val: Val::Runway,
    },
    Spec {
        path: &["flightPlan", "flightRules"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "rawFlightRules"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "ECID"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "sfpn"],
        val: Val::Uint(8),
    },
    Spec {
        path: &["flightPlan", "ptdTime"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "entryFix"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "exitFix"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "type"],
        val: Val::Code,
    },
    Spec {
        path: &["flightPlan", "status"],
        val: Val::Word,
    },
    Spec {
        path: &["track", "pseudo"],
        val: Val::Flag,
    },
    Spec {
        path: &["track", "frozen"],
        val: Val::Flag,
    },
    Spec {
        path: &["track", "new"],
        val: Val::Flag,
    },
    Spec {
        path: &["track", "adsb"],
        val: Val::Flag,
    },
    Spec {
        path: &["recType"],
        val: Val::Code,
    },
    Spec {
        path: &["recSrc"],
        val: Val::Code,
    },
    Spec {
        path: &["recSTARSSrcID"],
        val: Val::Code,
    },
    Spec {
        path: &["recSTARSTimestamp"],
        val: Val::Int {
            lo: 0,
            hi: MS_PER_DAY - 1,
        },
    },
    Spec {
        path: &["recSAFAReceiptTime"],
        val: Val::TimeMs,
    },
    Spec {
        path: &["track", "coast"],
        val: Val::Flag,
    },
    Spec {
        path: &["flightPlan", "delete"],
        val: Val::Flag,
    },
    Spec {
        path: &["flightPlan", "suspended"],
        val: Val::Flag,
    },
];

/// The message-level fields, read with the same walker as a record's: `src`, the producing TRACON.
const ROOT_SPECS: [Spec; 1] = [Spec {
    path: &["src"],
    val: Val::Code,
}];
const ROOT_NAMES: [&str; 1] = ["src"];
/// Under the root, the records are read apart.
const ROOT_SKIP: [&[&str]; 1] = [&["record"]];

/// Known elements that are deliberately not read (not counted as unknown); each met one is
/// counted per path in [`TaisMessage::skipped`].
const SKIP: [&[&str]; 5] = [
    &["flightPlan", "scratchPad1"],
    &["flightPlan", "scratchPad2"],
    &["flightPlan", "rnav"],
    &["flightPlan", "equipmentSuffix"],
    &["enhancedData"],
];

/// One `record`: a track and the flight plan it is associated with, in fixed units. A field is
/// meaningful only if its bit is set in `present`; `errors` has the bit of every field that was
/// present but refused (see the message's error list); `invalidated` has the bit of every
/// field the sender marked `r="1"`; `present_empty` has the bit of every text field whose
/// element is present with no text (absent, not an error).
// A7.2: cold struct, size guard waived (a parse result held per message, not a hot collection)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaisRecord {
    pub present: u64,
    pub errors: u64,
    pub invalidated: u64,
    pub present_empty: u64,
    /// Byte offset of the `record` element's name in the message.
    pub offset: u32,
    /// `track/mrtTime` as Unix milliseconds (UTC); `None` if absent or refused.
    pub mrt_time_ms: Option<i64>,
    /// `track/lat` in 1e-7 degree.
    pub lat_e7: Option<i32>,
    /// `track/lon` in 1e-7 degree.
    pub lon_e7: Option<i32>,
    /// `track/reportedAltitude` in feet (ASSUMED feet).
    pub reported_alt_ft: Option<i32>,
    /// `flightPlan/requestedAltitude` in feet (ASSUMED feet).
    pub requested_alt_ft: Option<i32>,
    /// `flightPlan/assignedAltitude` in feet (ASSUMED feet).
    pub assigned_alt_ft: Option<i32>,
    /// `track/vx` in hundredths of a knot, east (checked against ADS-B ground speed, OA-STD-048).
    pub vx_kt_e2: Option<i32>,
    /// `track/vy` in hundredths of a knot, north (checked against ADS-B ground speed, OA-STD-048).
    pub vy_kt_e2: Option<i32>,
    /// `track/vVert` in feet per minute (ASSUMED).
    pub vvert_ftmin: Option<i32>,
    /// `track/trackNum`.
    pub track_num: Option<u32>,
    /// `flightPlan/sfpn`.
    pub sfpn: Option<u32>,
    /// `track/acAddress`, the 24-bit Mode S address (ASSUMED hex text).
    pub mode_s_addr: Option<u32>,
    /// `track/reportedBeaconCode`: four octal digits read as a decimal number.
    pub reported_beacon: Option<u16>,
    /// `flightPlan/assignedBeaconCode`: four octal digits read as a decimal number.
    pub assigned_beacon: Option<u16>,
    pub track_status: [u8; 8],
    pub acid: [u8; 8],
    pub ac_type: [u8; 8],
    pub airport: [u8; 8],
    pub runway: [u8; 8],
    pub flight_rules: [u8; 8],
    pub raw_flight_rules: [u8; 8],
    pub ecid: [u8; 8],
    pub ptd_time: [u8; 8],
    pub entry_fix: [u8; 8],
    pub exit_fix: [u8; 8],
    pub plan_type: [u8; 8],
    pub plan_status: [u8; 16],
    /// `track/pseudo`, `track/frozen`, `track/new`, `track/adsb`, `track/coast` and the flight
    /// plan's `delete` and `suspended` (`xs:boolean`); `None` if absent or refused, never
    /// `false`. `adsb` is the candidate radar-only marker.
    pub pseudo: Option<bool>,
    pub frozen: Option<bool>,
    /// `track/coast`: the position is dead-reckoned, not measured.
    pub coast: Option<bool>,
    pub is_new: Option<bool>,
    pub adsb: Option<bool>,
    pub plan_delete: Option<bool>,
    pub plan_suspended: Option<bool>,
    /// Record header `recType`, `recSrc` and `recSTARSSrcID`.
    pub rec_type: [u8; 8],
    pub rec_src: [u8; 8],
    pub rec_stars_src_id: [u8; 8],
    /// `recSTARSTimestamp`: observed as 3 to 8 digits that grow through the day, so read as
    /// milliseconds since midnight UTC (confirmed by the feed latency on real data, see the
    /// module doc).
    pub rec_stars_tod_ms: Option<i32>,
    /// `recSAFAReceiptTime` as Unix milliseconds (UTC).
    pub rec_safa_receipt_ms: Option<i64>,
}

/// A whole TAIS message.
// A7.2: cold struct, size guard waived
#[derive(Clone, Debug)]
pub struct TaisMessage {
    /// `src`, the producing TRACON, zero padded; meaningful only if `src_present`.
    pub src: [u8; 8],
    pub src_present: bool,
    pub records: Vec<TaisRecord>,
    /// Every refused field, in document order, up to [`Limits::max_errors`].
    pub errors: Vec<FieldError>,
    /// Field errors past the limit (counted, not kept).
    pub errors_dropped: u64,
    /// Elements outside the known structure (topmost of each subtree).
    pub unknown_elements: u64,
    /// Known elements met and not read, per path below the record and how often.
    pub skipped: Vec<(String, u64)>,
}

/// A bit for field `f`.
pub const fn tais_bit(f: TaisField) -> u64 {
    1u64 << (f as u32)
}

fn int(slots: &[Slot], f: TaisField) -> Option<i64> {
    match slots.get(f as usize) {
        Some(Slot::Ok(Got::Int(v))) => Some(*v),
        _ => None,
    }
}

fn word(slots: &[Slot], f: TaisField) -> Option<[u8; 16]> {
    match slots.get(f as usize) {
        Some(Slot::Ok(Got::Word(c))) => Some(*c),
        _ => None,
    }
}

fn code(slots: &[Slot], f: TaisField) -> Option<[u8; 8]> {
    match slots.get(f as usize) {
        Some(Slot::Ok(Got::Code(c))) => Some(*c),
        _ => None,
    }
}

/// Parses a message that [`crate::classify`] called [`Kind::TaisTrackAndFlightPlan`]. A record
/// with a refused field is kept with the field absent. Counts records, fields and unknown
/// elements into `stats`, including the records read before a [`StdError::TooManyRecords`] or
/// [`StdError::TooDeep`] refusal; the refusal itself is counted in `stats.errors`. It does not
/// count the message: [`crate::parse_message`] does, once, when it classifies.
pub fn parse_tais(
    doc: &Doc<'_>,
    limits: &Limits,
    stats: &mut Stats,
) -> Result<TaisMessage, StdError> {
    let k = crate::classify(doc);
    if k != Kind::TaisTrackAndFlightPlan {
        let e = StdError::WrongKind { kind: k };
        stats.observe_error(&e);
        return Err(e);
    }
    let tx = text_index(doc);
    // The first step, before any count: a message with a record timed in the sealed window is
    // dropped whole (OA-SEAL-014).
    let gone = prescan(
        doc,
        &tx,
        limits.drop_window,
        b"record",
        // Both observation times of a record: the track's and the SAFA receipt time (the
        // STARS timestamp is a time of day, not a time).
        &[&[b"track", b"mrtTime"], &[b"recSAFAReceiptTime"]],
    );
    if gone > 0 {
        stats.sealed_window_dropped += gone;
        return Ok(TaisMessage {
            src: [0; 8],
            src_present: false,
            records: Vec::new(),
            errors: Vec::new(),
            errors_dropped: 0,
            unknown_elements: 0,
            skipped: Vec::new(),
        });
    }
    let root = ElemIx(0);
    let mut msg = TaisMessage {
        src: [0; 8],
        src_present: false,
        records: Vec::new(),
        errors: Vec::new(),
        errors_dropped: 0,
        unknown_elements: 0,
        skipped: Vec::new(),
    };
    let mut unknown: Vec<(String, u64)> = Vec::new();
    let mut skipped: Vec<(String, u64)> = Vec::new();
    let mut errors = Vec::new();
    let mut dropped = 0u64;
    let mut sink = Sink {
        errors: &mut errors,
        max_errors: limits.max_errors,
        errors_dropped: &mut dropped,
        unknown: &mut unknown,
        skipped: &mut skipped,
        unknown_dropped: 0,
        invalidated: 0,
    };
    let mut root_slots = [Slot::Empty; 1];
    // The root's own depth is one level, so the walk cannot be too deep.
    let _ = walk(
        doc,
        &tx,
        root,
        &ROOT_SPECS,
        &ROOT_NAMES,
        &ROOT_SKIP,
        &mut root_slots,
        &mut sink,
    );
    // The root's skip entry is only the record element, read apart below: not a skipped field.
    sink.skipped.clear();
    if let Some(Slot::Ok(Got::Code(v))) = root_slots.first() {
        msg.src = *v;
        msg.src_present = true;
    }
    let mut refusal = None;
    for c in children(doc, root) {
        if name_of(doc, c) != b"record" || !in_message_ns(doc, c) {
            continue;
        }
        if msg.records.len() >= limits.max_records {
            refusal = Some(StdError::TooManyRecords {
                limit: limits.max_records,
                offset: elem_offset(doc, c),
            });
            break;
        }
        match record(doc, &tx, c, &mut sink) {
            Ok(r) => msg.records.push(r),
            Err(off) => {
                refusal = Some(StdError::TooDeep { offset: off });
                break;
            }
        }
    }
    let invalidated = sink.invalidated;
    let unknown_dropped = sink.unknown_dropped;
    msg.errors = errors;
    msg.errors_dropped = dropped;
    msg.skipped = skipped;
    msg.unknown_elements = unknown.iter().map(|(_, n)| *n).sum::<u64>() + unknown_dropped;
    stats.observe_tais(&msg, &unknown, unknown_dropped, invalidated, limits);
    match refusal {
        Some(e) => {
            stats.observe_error(&e);
            Err(e)
        }
        None => Ok(msg),
    }
}

fn record(
    doc: &Doc<'_>,
    tx: &crate::walk::TextIndex,
    rec: ElemIx,
    sink: &mut Sink<'_>,
) -> Result<TaisRecord, u32> {
    let mut slots = [Slot::Empty; TAIS_FIELD_COUNT];
    walk(
        doc,
        tx,
        rec,
        &SPECS,
        &TAIS_FIELD_NAMES,
        &SKIP,
        &mut slots,
        sink,
    )?;
    let offset = elem_offset(doc, rec);
    // A position, and a velocity, is a pair: one half alone (a delta-encoded message) or a half
    // beside a refused one is refused, and both halves are absent.
    for (a, b) in [
        (TaisField::Lat, TaisField::Lon),
        (TaisField::Vx, TaisField::Vy),
    ] {
        refuse_half_pair(
            &mut slots,
            &TAIS_FIELD_NAMES,
            (a as usize, b as usize),
            sink,
            offset,
        );
    }
    let (mut present, mut errors, mut invalidated, mut present_empty) = (0u64, 0u64, 0u64, 0u64);
    for (i, s) in slots.iter().enumerate() {
        let bit = 1u64 << i;
        match s {
            Slot::Ok(_) => present |= bit,
            Slot::Bad => errors |= bit,
            Slot::Invalid => invalidated |= bit,
            Slot::Blank => present_empty |= bit,
            Slot::Empty => {}
        }
    }
    let i32_of = |f| int(&slots, f).and_then(|v| i32::try_from(v).ok());
    let u32_of = |f| int(&slots, f).and_then(|v| u32::try_from(v).ok());
    let u16_of = |f| int(&slots, f).and_then(|v| u16::try_from(v).ok());
    let flag = |f| int(&slots, f).map(|v| v == 1);
    let c = |f| code(&slots, f).unwrap_or([0; 8]);
    Ok(TaisRecord {
        present,
        errors,
        invalidated,
        present_empty,
        offset,
        mrt_time_ms: int(&slots, TaisField::MrtTime),
        lat_e7: i32_of(TaisField::Lat),
        lon_e7: i32_of(TaisField::Lon),
        reported_alt_ft: i32_of(TaisField::ReportedAltitude),
        requested_alt_ft: i32_of(TaisField::RequestedAltitude),
        assigned_alt_ft: i32_of(TaisField::AssignedAltitude),
        vx_kt_e2: i32_of(TaisField::Vx),
        vy_kt_e2: i32_of(TaisField::Vy),
        vvert_ftmin: i32_of(TaisField::VVert),
        track_num: u32_of(TaisField::TrackNum),
        sfpn: u32_of(TaisField::Sfpn),
        mode_s_addr: u32_of(TaisField::AcAddress),
        reported_beacon: u16_of(TaisField::ReportedBeacon),
        assigned_beacon: u16_of(TaisField::AssignedBeacon),
        track_status: c(TaisField::TrackStatus),
        acid: c(TaisField::Acid),
        ac_type: c(TaisField::AcType),
        airport: c(TaisField::Airport),
        runway: c(TaisField::Runway),
        flight_rules: c(TaisField::FlightRules),
        raw_flight_rules: c(TaisField::RawFlightRules),
        ecid: c(TaisField::Ecid),
        ptd_time: c(TaisField::PtdTime),
        entry_fix: c(TaisField::EntryFix),
        exit_fix: c(TaisField::ExitFix),
        plan_type: c(TaisField::PlanType),
        plan_status: word(&slots, TaisField::PlanStatus).unwrap_or([0; 16]),
        pseudo: flag(TaisField::TrackPseudo),
        frozen: flag(TaisField::TrackFrozen),
        coast: flag(TaisField::TrackCoast),
        is_new: flag(TaisField::TrackNew),
        adsb: flag(TaisField::TrackAdsb),
        plan_delete: flag(TaisField::PlanDelete),
        plan_suspended: flag(TaisField::PlanSuspended),
        rec_type: c(TaisField::RecType),
        rec_src: c(TaisField::RecSrc),
        rec_stars_src_id: c(TaisField::RecStarsSrcId),
        rec_stars_tod_ms: i32_of(TaisField::RecStarsTimestamp),
        rec_safa_receipt_ms: int(&slots, TaisField::RecSafaReceiptTime),
    })
}
