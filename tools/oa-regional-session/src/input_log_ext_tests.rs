//! The input-log codec for performance envelopes, alert-control commands, controller-tool
//! commands and input errors, byte for byte: every variant and inner enum value with its tag
//! written by hand, each list and text bound at the limit and one over, and an unknown tag,
//! a truncated record and trailing bytes refused.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::alert_control::{AlertControlCommand, AlertControlKind, AlertControlRequest};
use crate::emergency_marks::{Detail, DetailField, TypeName};
use crate::input::InputError;
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_codec_ext::{
    decode_alert_command, decode_ctl, decode_envelopes, decode_input_error, encode_alert_command,
    encode_ctl, encode_envelopes, encode_input_error,
};
use crate::input_log_codec_tests::{check, refuses, seq, B};
use oa_audit_core::Role;
use oa_display::core::ctl_tools::{Anchor, CtlCommand, CtlKind};
use oa_flight::trajectory::{FlightKey, PerformanceEnvelope, PerformanceSource, PerformanceStatus};
use oa_safety::inhibit::{GroupSuppressPurpose, TrackCase};
use std::collections::BTreeSet;

/// No wildcard: a new performance source does not compile until it is listed here.
fn source_slot(source: PerformanceSource) -> usize {
    match source {
        PerformanceSource::Measured => 0,
        PerformanceSource::EmpiricalModel => 1,
        PerformanceSource::Unavailable => 2,
    }
}

/// No wildcard: a new performance status does not compile until it is listed here.
fn status_slot(status: PerformanceStatus) -> usize {
    match status {
        PerformanceStatus::Valid => 0,
        PerformanceStatus::Contradictory => 1,
    }
}

fn envelope(n: u8, source: PerformanceSource, status: PerformanceStatus) -> PerformanceEnvelope {
    PerformanceEnvelope {
        key: FlightKey {
            gufi: seq(n),
            aircraft_address: 0x0102_0304 + u32::from(n),
            centre: *b"ZAU1",
            plan_id: seq(n + 20),
        },
        reserved_key_align: seq(n + 40),
        source_ms: 1000 + i64::from(n),
        available_ms: 2000,
        message_id: 77,
        max_age_ms: 5000,
        max_climb_fpm: 3000,
        max_descent_fpm: 4000,
        max_groundspeed_mmps: 250_000,
        reserved_speed_cap: 9,
        source,
        status,
        reserved: seq(n + 50),
    }
}

fn envelope_bytes(n: u8, source_tag: u8, status_tag: u8) -> Vec<u8> {
    B::default()
        .raw(&seq::<16>(n))
        .u32(0x0102_0304 + u32::from(n))
        .raw(b"ZAU1")
        .raw(&seq::<12>(n + 20))
        .raw(&seq::<4>(n + 40))
        .i64(1000 + i64::from(n))
        .i64(2000)
        .u64(77)
        .i64(5000)
        .u32(3000)
        .u32(4000)
        .u32(250_000)
        .u32(9)
        .u8(source_tag)
        .u8(status_tag)
        .raw(&seq::<6>(n + 50))
        .done()
}

// REQ: OA-REG-078
#[test]
fn performance_envelopes_have_exact_bytes_for_every_source_and_status() {
    let all_sources = [
        (PerformanceSource::Measured, 0),
        (PerformanceSource::EmpiricalModel, 1),
        (PerformanceSource::Unavailable, 255),
    ];
    let all_status = [
        (PerformanceStatus::Valid, 0),
        (PerformanceStatus::Contradictory, 1),
    ];
    assert_eq!(
        all_sources
            .iter()
            .map(|(s, _)| source_slot(*s))
            .collect::<BTreeSet<_>>(),
        (0..3).collect()
    );
    assert_eq!(
        all_status
            .iter()
            .map(|(s, _)| status_slot(*s))
            .collect::<BTreeSet<_>>(),
        (0..2).collect()
    );
    let enc = |e: &mut Enc, rows: &Vec<PerformanceEnvelope>| encode_envelopes(e, rows).unwrap();
    let mut rows = Vec::new();
    let mut bytes = B::default().u32(6);
    for (i, (source, source_tag)) in all_sources.iter().enumerate() {
        for (j, (status, status_tag)) in all_status.iter().enumerate() {
            let n = u8::try_from(i * 2 + j).unwrap();
            rows.push(envelope(n, *source, *status));
            bytes = bytes.raw(&envelope_bytes(n, *source_tag, *status_tag));
        }
    }
    check(&rows, &bytes.done(), enc, |d| decode_envelopes(d, 6));
    check(&Vec::new(), &[0, 0, 0, 0], enc, |d| decode_envelopes(d, 0));
}

// REQ: OA-REG-078
#[test]
fn performance_envelope_counts_tags_and_truncation_are_refused() {
    let one = B::default().u32(1).raw(&envelope_bytes(0, 0, 0)).done();
    let dec = |d: &mut Dec<'_>| decode_envelopes(d, 1);
    assert_eq!(dec(&mut Dec::new(&one)).unwrap().len(), 1);
    // A count of two against a bound of one is refused before any row is read.
    refuses(
        &[2, 0, 0, 0],
        dec,
        CodecError::BadValue("list length over bound"),
    );
    // A count at the bound with no row behind it is truncation.
    refuses(&[1, 0, 0, 0], dec, CodecError::Truncated);
    for (tag, name) in [(2, "performance source"), (254, "performance source")] {
        let bad = B::default().u32(1).raw(&envelope_bytes(0, tag, 0)).done();
        refuses(&bad, dec, CodecError::UnknownTag(name, tag));
    }
    let bad = B::default().u32(1).raw(&envelope_bytes(0, 0, 2)).done();
    refuses(&bad, dec, CodecError::UnknownTag("performance status", 2));
}

/// No wildcard: a new alert-control request does not compile until it is listed here.
fn request_slot(request: &AlertControlRequest) -> usize {
    match request {
        AlertControlRequest::PairSuppress { .. } => 0,
        AlertControlRequest::GroupSuppress { .. } => 1,
        AlertControlRequest::AreaInhibit { .. } => 2,
        AlertControlRequest::Remove { .. } => 3,
        AlertControlRequest::TerrainVolume { .. } => 4,
        AlertControlRequest::TerrainAircraft { .. } => 5,
        AlertControlRequest::TerrainAll => 6,
        AlertControlRequest::EmergencyAcknowledge { .. } => 7,
        AlertControlRequest::EmergencyMark { .. } => 8,
        AlertControlRequest::EmergencyEnd { .. } => 9,
        AlertControlRequest::EmergencyDetail { .. } => 10,
        AlertControlRequest::EmergencyClear { .. } => 11,
        AlertControlRequest::EmergencyMove { .. } => 12,
        AlertControlRequest::EmergencyChecked { .. } => 13,
        AlertControlRequest::EmergencyPassed { .. } => 14,
        AlertControlRequest::EmergencyFlight { .. } => 15,
    }
}

/// No wildcard: a new control kind does not compile until it is listed here.
fn control_kind_slot(kind: AlertControlKind) -> usize {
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

/// No wildcard: a new group purpose does not compile until it is listed here.
fn purpose_slot(purpose: GroupSuppressPurpose) -> usize {
    match purpose {
        GroupSuppressPurpose::MilitarySpecialOperation => 0,
        GroupSuppressPurpose::Other => 1,
    }
}

fn command(reason: &str, request: AlertControlRequest) -> AlertControlCommand {
    AlertControlCommand {
        principal: 51,
        time_ns: 24_000_000_000,
        reason: reason.to_owned(),
        role: None,
        request,
    }
}

/// The command's bytes before its request: the last one is the role, 0 for no claim.
fn command_head(reason: &[u8]) -> B {
    B::default()
        .u64(51)
        .u64(24_000_000_000)
        .u32(u32::try_from(reason.len()).unwrap())
        .raw(reason)
        .u8(0)
}

fn enc_command(e: &mut Enc, c: &AlertControlCommand) {
    encode_alert_command(e, c).unwrap();
}

/// The requests on the marked emergencies and their bytes.
fn emergency_mark_rows() -> Vec<(AlertControlRequest, Vec<u8>)> {
    vec![
        (
            AlertControlRequest::EmergencyMark { key: 0xABC101 },
            B::default().u8(9).u32(0xABC101).done(),
        ),
        (
            AlertControlRequest::EmergencyEnd {
                id: 7,
                selected: Some(0xABC101),
                named: None,
            },
            B::default().u8(10).u32(7).u32(0xABC101).raw(&[0; 8]).done(),
        ),
        (
            AlertControlRequest::EmergencyEnd {
                id: 7,
                selected: None,
                named: Some(*b"UAL101\0\0"),
            },
            B::default().u8(10).u32(7).u32(0).raw(b"UAL101\0\0").done(),
        ),
        (
            AlertControlRequest::EmergencyDetail {
                id: 7,
                detail: Detail::Persons(3),
            },
            B::default().u8(11).u32(7).u8(3).u32(3).done(),
        ),
        (
            AlertControlRequest::EmergencyDetail {
                id: 7,
                detail: Detail::Type(TypeName::new(b"B738").unwrap()),
            },
            B::default().u8(11).u32(7).u8(4).u8(4).raw(b"B738").done(),
        ),
        (
            AlertControlRequest::EmergencyClear {
                id: 7,
                field: DetailField::Persons,
            },
            B::default().u8(12).u32(7).u8(3).done(),
        ),
        (
            AlertControlRequest::EmergencyMove { id: 7, key: 9 },
            B::default().u8(13).u32(7).u32(9).done(),
        ),
        (
            AlertControlRequest::EmergencyChecked { ids: vec![7, 9] },
            B::default().u8(14).u8(2).u32(7).u32(9).done(),
        ),
        (
            AlertControlRequest::EmergencyPassed {
                id: 7,
                callsign: *b"UAL101\0\0",
            },
            B::default().u8(15).u32(7).raw(b"UAL101\0\0").done(),
        ),
        (
            AlertControlRequest::EmergencyFlight {
                callsign: *b"UAL101\0\0",
                plan: *b"PLAN00000001",
            },
            B::default()
                .u8(16)
                .raw(b"UAL101\0\0")
                .raw(b"PLAN00000001")
                .done(),
        ),
    ]
}

// REQ: OA-REG-078
#[test]
fn every_alert_control_request_has_its_exact_bytes() {
    assert_eq!(
        [
            (AlertControlKind::Pair, 0),
            (AlertControlKind::Group, 1),
            (AlertControlKind::Area, 2),
            (AlertControlKind::Terrain, 3),
            (AlertControlKind::TerrainAircraft, 4),
            (AlertControlKind::TerrainAll, 5),
            (AlertControlKind::Emergency, 6),
            (AlertControlKind::EmergencyMark, 7)
        ]
        .iter()
        .map(|(k, _)| control_kind_slot(*k))
        .collect::<BTreeSet<_>>(),
        (0..8).collect()
    );
    assert_eq!(
        [
            GroupSuppressPurpose::MilitarySpecialOperation,
            GroupSuppressPurpose::Other
        ]
        .map(purpose_slot),
        [0, 1]
    );
    let mut rows = vec![
        (
            AlertControlRequest::PairSuppress {
                addr_a: 0xA1,
                addr_b: 0xB2,
                duration_ns: 10_000,
            },
            B::default().u8(0).u32(0xA1).u32(0xB2).i64(10_000).done(),
        ),
        (
            AlertControlRequest::GroupSuppress {
                members: vec![5, 6, 7],
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: -3,
            },
            B::default()
                .u8(1)
                .u32(3)
                .u32(5)
                .u32(6)
                .u32(7)
                .u8(1)
                .i64(-3)
                .done(),
        ),
        (
            AlertControlRequest::GroupSuppress {
                members: vec![],
                purpose: GroupSuppressPurpose::Other,
                duration_ns: 4,
            },
            B::default().u8(1).u32(0).u8(255).i64(4).done(),
        ),
        (
            AlertControlRequest::AreaInhibit {
                vertices: vec![(1, -2), (3, -4)],
                alt_low_ft: -500,
                alt_high_ft: 18_000,
                duration_ns: 99,
            },
            B::default()
                .u8(2)
                .u32(2)
                .i32(1)
                .i32(-2)
                .i32(3)
                .i32(-4)
                .i32(-500)
                .i32(18_000)
                .i64(99)
                .done(),
        ),
        (
            AlertControlRequest::TerrainVolume { volume: 7 },
            B::default().u8(5).u32(7).done(),
        ),
        (
            AlertControlRequest::TerrainAircraft {
                addr: 0xAC0001,
                case: TrackCase::BelowMinKnown,
            },
            B::default().u8(6).u32(0xAC0001).u8(3).done(),
        ),
        (AlertControlRequest::TerrainAll, B::default().u8(7).done()),
        (
            AlertControlRequest::EmergencyAcknowledge {
                addr: 0xABCDEF,
                code: 0o7700,
            },
            B::default().u8(8).u32(0xABCDEF).u16(0o7700).done(),
        ),
    ];
    rows.extend(emergency_mark_rows());
    for (kind, tag) in [
        (AlertControlKind::Pair, 0),
        (AlertControlKind::Group, 1),
        (AlertControlKind::Area, 2),
        (AlertControlKind::Terrain, 3),
        (AlertControlKind::TerrainAircraft, 4),
        (AlertControlKind::TerrainAll, 5),
        (AlertControlKind::Emergency, 6),
        (AlertControlKind::EmergencyMark, 7),
    ] {
        rows.push((
            AlertControlRequest::Remove { kind, id: 42 },
            B::default().u8(3).u8(tag).u32(42).done(),
        ));
    }
    assert_eq!(
        rows.iter()
            .map(|(r, _)| request_slot(r))
            .collect::<BTreeSet<_>>(),
        (0..16).collect()
    );
    for (request, bytes) in rows {
        let expect = command_head(b"ok").raw(&bytes).done();
        check(
            &command("ok", request),
            &expect,
            enc_command,
            decode_alert_command,
        );
    }
}

/// No wildcard: a new role does not compile until it is listed here.
fn role_slot(role: Role) -> u8 {
    match role {
        Role::Monitor => 1,
        Role::Operate => 2,
        Role::Configure => 3,
    }
}

// REQ: OA-REG-078
#[test]
fn a_claimed_role_has_its_exact_byte_and_an_unknown_one_is_refused() {
    let remove = AlertControlRequest::Remove {
        kind: AlertControlKind::Pair,
        id: 1,
    };
    let before_role = B::default().u64(51).u64(24_000_000_000).u32(2).raw(b"ok");
    let bytes = |role: u8| {
        B::default()
            .raw(&before_role.0)
            .u8(role)
            .raw(&[3, 0, 1, 0, 0, 0])
            .done()
    };
    let roles = [Role::Monitor, Role::Operate, Role::Configure];
    for (role, tag) in [(None, 0)]
        .into_iter()
        .chain(roles.map(|role| (Some(role), role_slot(role))))
    {
        let value = AlertControlCommand {
            role,
            ..command("ok", remove.clone())
        };
        check(&value, &bytes(tag), enc_command, decode_alert_command);
    }
    refuses(
        &bytes(4),
        decode_alert_command,
        CodecError::UnknownTag("claimed role", 4),
    );
}

// REQ: OA-REG-078
#[test]
fn alert_control_unknown_tags_and_bad_reasons_are_refused() {
    let head = command_head(b"");
    let tail = |bytes: &[u8]| B::default().raw(&head.0).raw(bytes).done();
    refuses(
        &tail(&[17]),
        decode_alert_command,
        CodecError::UnknownTag("control request", 17),
    );
    // Tag 4 was the terrain inhibit of a free-form area, which no console takes now.
    refuses(
        &tail(&[4, 1, 0, 0, 0, 0]),
        decode_alert_command,
        CodecError::UnknownTag("control request", 4),
    );
    // A case number outside the three is refused by name.
    for bad in [0, 4, 255] {
        refuses(
            &tail(&[6, 1, 0, 0, 0, bad]),
            decode_alert_command,
            CodecError::UnknownTag("terrain case", bad),
        );
    }
    refuses(
        &tail(&[3, 8, 0, 0, 0, 0]),
        decode_alert_command,
        CodecError::UnknownTag("control kind", 8),
    );
    for bad in [0, 2, 254] {
        let bytes = tail(&[1, 0, 0, 0, 0, bad]);
        refuses(
            &bytes,
            decode_alert_command,
            CodecError::UnknownTag("group purpose", bad),
        );
    }
    let bytes = command_head(&[0xFF, 0xFE]).u8(3).u8(0).u32(1).done();
    refuses(
        &bytes,
        decode_alert_command,
        CodecError::BadValue("control reason"),
    );
}

// REQ: OA-REG-078
#[test]
fn alert_control_reason_and_list_bounds_are_exact() {
    let remove = AlertControlRequest::Remove {
        kind: AlertControlKind::Pair,
        id: 1,
    };
    let tail = [3u8, 0, 1, 0, 0, 0];
    // Sixty-four bytes of reason pass; sixty-five do not, on the way out and on the way in.
    let at = "a".repeat(64);
    let expect = command_head(at.as_bytes()).raw(&tail).done();
    check(
        &command(&at, remove.clone()),
        &expect,
        enc_command,
        decode_alert_command,
    );
    let over = "a".repeat(65);
    let mut enc = Enc::new();
    assert_eq!(
        encode_alert_command(&mut enc, &command(&over, remove)),
        Err(CodecError::BadValue("control reason length"))
    );
    let header = B::default().u64(51).u64(24_000_000_000).u32(65).done();
    refuses(
        &header,
        decode_alert_command,
        CodecError::BadValue("list length over bound"),
    );
    // A thousand and twenty-four members or vertices pass; one more does not.
    let members: Vec<u32> = (0..1024).collect();
    let group = AlertControlRequest::GroupSuppress {
        members,
        purpose: GroupSuppressPurpose::Other,
        duration_ns: 1,
    };
    let mut body = B::default().u8(1).u32(1024);
    for member in 0..1024u32 {
        body = body.u32(member);
    }
    let expect = command_head(b"").raw(&body.u8(255).i64(1).done()).done();
    check(
        &command("", group),
        &expect,
        enc_command,
        decode_alert_command,
    );
    let vertices: Vec<(i32, i32)> = (0..1024).map(|i| (i, -i)).collect();
    let area = AlertControlRequest::AreaInhibit {
        vertices,
        alt_low_ft: 0,
        alt_high_ft: 1,
        duration_ns: 2,
    };
    let mut body = B::default().u8(2).u32(1024);
    for i in 0..1024i32 {
        body = body.i32(i).i32(-i);
    }
    let expect = command_head(b"")
        .raw(&body.i32(0).i32(1).i64(2).done())
        .done();
    check(
        &command("", area),
        &expect,
        enc_command,
        decode_alert_command,
    );
    for tag in [1u8, 2] {
        let bytes = command_head(b"").u8(tag).u32(1025).done();
        refuses(
            &bytes,
            decode_alert_command,
            CodecError::BadValue("list length over bound"),
        );
        let bytes = command_head(b"").u8(tag).u32(1024).done();
        refuses(&bytes, decode_alert_command, CodecError::Truncated);
    }
}

/// No wildcard: a new anchor does not compile until it is listed here.
fn anchor_slot(anchor: &Anchor) -> usize {
    match anchor {
        Anchor::Target(_) => 0,
        Anchor::Point { .. } => 1,
    }
}

/// No wildcard: a new tool command does not compile until it is listed here.
fn ctl_slot(command: &CtlCommand) -> usize {
    match command {
        CtlCommand::Line(..) => 0,
        CtlCommand::Halo(..) => 1,
        CtlCommand::Sep(..) => 2,
        CtlCommand::Trail(_) => 3,
        CtlCommand::Look(_) => 4,
        CtlCommand::Clear(_) => 5,
    }
}

/// No wildcard: a new tool kind does not compile until it is listed here.
fn ctl_kind_slot(kind: CtlKind) -> usize {
    match kind {
        CtlKind::Lines => 0,
        CtlKind::Halos => 1,
        CtlKind::Seps => 2,
        CtlKind::Looks => 3,
        CtlKind::All => 4,
    }
}

// REQ: OA-REG-078
#[test]
fn every_controller_tool_command_has_its_exact_bytes() {
    let kinds = [
        (CtlKind::Lines, 0),
        (CtlKind::Halos, 1),
        (CtlKind::Seps, 2),
        (CtlKind::Looks, 3),
        (CtlKind::All, 4),
    ];
    assert_eq!(
        kinds
            .iter()
            .map(|(k, _)| ctl_kind_slot(*k))
            .collect::<BTreeSet<_>>(),
        (0..5).collect()
    );
    let mut rows = vec![
        (
            CtlCommand::Line(
                Anchor::Target(5),
                Anchor::Point {
                    lat_e7: -3,
                    lon_e7: 4,
                },
            ),
            B::default().u8(0).u8(0).u32(5).u8(1).i32(-3).i32(4).done(),
        ),
        (
            CtlCommand::Line(
                Anchor::Point {
                    lat_e7: 7,
                    lon_e7: -8,
                },
                Anchor::Target(6),
            ),
            B::default().u8(0).u8(1).i32(7).i32(-8).u8(0).u32(6).done(),
        ),
        (
            CtlCommand::Halo(0xAB, 25),
            B::default().u8(1).u32(0xAB).u16(25).done(),
        ),
        (
            CtlCommand::Sep(3, 4),
            B::default().u8(2).u32(3).u32(4).done(),
        ),
        (CtlCommand::Trail(6), vec![3, 6]),
        (
            CtlCommand::Look(*b"ZAU12\0\0\0"),
            B::default().u8(4).raw(b"ZAU12\0\0\0").done(),
        ),
    ];
    for (kind, tag) in kinds {
        rows.push((CtlCommand::Clear(kind), vec![5, tag]));
    }
    assert_eq!(
        rows.iter()
            .map(|(c, _)| ctl_slot(c))
            .collect::<BTreeSet<_>>(),
        (0..6).collect()
    );
    assert_eq!(
        [
            Anchor::Target(1),
            Anchor::Point {
                lat_e7: 0,
                lon_e7: 0
            }
        ]
        .iter()
        .map(anchor_slot)
        .collect::<BTreeSet<_>>(),
        (0..2).collect()
    );
    for (command, bytes) in &rows {
        check(command, bytes, encode_ctl, decode_ctl);
    }
    refuses(&[6], decode_ctl, CodecError::UnknownTag("tool command", 6));
    refuses(&[0, 2], decode_ctl, CodecError::UnknownTag("anchor", 2));
    refuses(
        &[0, 0, 0, 0, 0, 0, 5],
        decode_ctl,
        CodecError::UnknownTag("anchor", 5),
    );
    refuses(&[5, 5], decode_ctl, CodecError::UnknownTag("tool kind", 5));
}

/// No wildcard: a new input error does not compile until it is listed here.
fn error_slot(error: InputError) -> usize {
    match error {
        InputError::RowTooLong => 0,
        InputError::BadFieldCount => 1,
        InputError::BadVersion => 2,
        InputError::UnknownSource => 3,
        InputError::UnknownEvent => 4,
        InputError::InvalidInteger => 5,
        InputError::InvalidHex => 6,
        InputError::EmptyIdentity => 7,
        InputError::AddressOutOfRange => 8,
        InputError::SourceAfterReceipt => 9,
        InputError::InvalidCoordinate => 10,
        InputError::InvalidCentre => 11,
        InputError::InvalidLabel => 12,
        InputError::TooManyFixes => 13,
        InputError::InvalidOperation => 14,
        InputError::InvalidFeedState => 15,
        InputError::SourceEventMismatch => 16,
        InputError::SealedTimestamp => 17,
        InputError::RadarBadRow => 18,
        InputError::RadarRowTooLong => 19,
        InputError::NotUtf8 => 20,
    }
}

// REQ: OA-REG-078
#[test]
fn every_input_error_has_its_exact_tag() {
    let all = [
        (InputError::RowTooLong, 0),
        (InputError::BadFieldCount, 1),
        (InputError::BadVersion, 2),
        (InputError::UnknownSource, 3),
        (InputError::UnknownEvent, 4),
        (InputError::InvalidInteger, 5),
        (InputError::InvalidHex, 6),
        (InputError::EmptyIdentity, 7),
        (InputError::AddressOutOfRange, 8),
        (InputError::SourceAfterReceipt, 9),
        (InputError::InvalidCoordinate, 10),
        (InputError::InvalidCentre, 11),
        (InputError::InvalidLabel, 12),
        (InputError::TooManyFixes, 13),
        (InputError::InvalidOperation, 14),
        (InputError::InvalidFeedState, 15),
        (InputError::SourceEventMismatch, 16),
        (InputError::SealedTimestamp, 17),
        (InputError::RadarBadRow, 18),
        (InputError::RadarRowTooLong, 19),
        (InputError::NotUtf8, 20),
    ];
    for (error, tag) in all {
        assert_eq!(error_slot(error), usize::from(tag));
        check(
            &error,
            &[tag],
            |e, v| encode_input_error(e, *v),
            decode_input_error,
        );
    }
    refuses(
        &[21],
        decode_input_error,
        CodecError::UnknownTag("input error", 21),
    );
}
