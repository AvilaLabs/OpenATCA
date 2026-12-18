//! Golden vectors: the bytes and the digest of a few small frames, checked in under
//! docs/interface/vectors/. An outside display builder checks their decoder against them.
//! `OA_BLESS_VECTORS=1 cargo test -p oa-display-interface --test golden` rewrites the files.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::*;
use oa_display_interface::*;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors")
}

fn text(s: &str) -> Text {
    Text::from_str_clipped(s).0
}

fn header(sequence: u64) -> Header {
    Header {
        build_id: [0xB1; 32],
        adaptation: [0xAD; 32],
        sequence,
        engine_time_ns: 1_800_000_000_000_000_000,
        ..Header::default()
    }
}

/// The vectors: name, what it shows, the frame.
/// The frame of minor 1: scope columns and a trail, an alert tail, an inhibit area, facts and overlays.
fn scope_vector() -> PresentationFrame {
    PresentationFrame {
        header: header(4),
        tracks: vec![TrackRecord {
            key: 0xA1B2C3,
            key_kind: KEY_ADDRESS,
            lat_e7: 413_000_000,
            lon_e7: -879_000_000,
            altitude_ft: 11_000,
            altitude_kind: ALT_REPORTED,
            east_mmps: 120_000,
            north_mmps: -45_000,
            vertical_rate_fpm: -500,
            callsign: *b"UAL123  ",
            beacon_code: 0o1234,
            beacon_state: BEACON_CURRENT,
            source_mix: SOURCE_MIX_NOT_PROVIDED,
            doubt: DOUBT_COAST,
            r95_mm: 92_600,
            meas_age_ms: 4_200,
            scope: Some(ScopeTarget {
                alt_ft: 11_000,
                ident_age_s: 3,
                r95_m_bits: 92.6f32.to_bits(),
                callsign: *b"UAL123\0\0",
                track_ddeg: 1_120,
                gs_dkt: 2_400,
                reacq_age_s: u16::MAX,
                ident: 0o1234,
                flags: 1,
                vrate_fpm: -500,
                ident_state: 1,
                meas_age_s: 4,
                trail_len: 2,
                first_trail: 0,
                detail: DETAIL_FULL,
                ground: GROUND_AIRBORNE,
                claims: 0,
                held: HELD_CALLSIGN | HELD_ASSIGNED | HELD_OWNER,
                flight_callsign: *b"UAL123\0\0",
                assigned_ft: 11_000,
                interim_ft: 0,
                owner: *b"ZAU12\0\0\0",
                ring: RING_ELIGIBLE,
            }),
        }],
        trail_points: vec![
            TrailPoint {
                lat_e7: 412_900_000,
                lon_e7: -879_100_000,
            },
            TrailPoint {
                lat_e7: 412_800_000,
                lon_e7: -879_200_000,
            },
        ],
        alerts: vec![AlertRecord {
            net: NET_TERRAIN,
            key_a: 0xA1B2C3,
            start_ns: 1_799_999_995_000_000_000,
            grade: 3,
            flags: FLAG_REQUIRED,
            mark_a: 0xA1B2C3,
            margin: -1_200,
            text: text("UAL123 WARNING?"),
            doubt: 1,
            tie: 1,
            state: MARK_WARNING,
            ..AlertRecord::default()
        }],
        inhibits: vec![InhibitArea {
            net: 0,
            start_ns: 1_799_999_000_000_000_000,
            end_ns: i64::MAX,
            first_vertex: 0,
            vertex_count: 3,
            label: text("CA INH ZAU12 TEST"),
        }],
        inhibit_points: vec![
            TrailPoint {
                lat_e7: 413_000_000,
                lon_e7: -879_000_000,
            },
            TrailPoint {
                lat_e7: 413_100_000,
                lon_e7: -879_000_000,
            },
            TrailPoint {
                lat_e7: 413_100_000,
                lon_e7: -878_900_000,
            },
        ],
        facts: Some(PictureFacts {
            newest_track_ns: 1_799_999_999_000_000_000,
            frozen_limit_ns: 5_000_000_000,
            flags: FACT_SURVEILLANCE | FACT_SCOPE,
            terrain_refused_caution: 0,
            terrain_refused_warning: 2,
        }),
        overlays: overlay_records(),
        overlay_points: overlay_trail(),
        ..PresentationFrame::default()
    }
}

fn overlay_records() -> Vec<Overlay> {
    vec![
        Overlay {
            kind: OVERLAY_SUA_RING,
            id: *b"R-5301\0\0",
            e: 3,
            first_point: 0,
            point_count: 3,
            ..Overlay::default()
        },
        Overlay {
            kind: OVERLAY_WAKE_CUE,
            first_point: 3,
            state: 0x81,
            a: 413_000_000,
            b: -879_000_000,
            c: 413_050_000,
            d: -879_050_000,
            e: (35 << 16) | 22,
            ..Overlay::default()
        },
        Overlay {
            kind: OVERLAY_OWNERSHIP,
            first_point: 3,
            id: *b"UAL123\0\0",
            other: *b"ZAU12\0\0\0",
            a: 0,
            b: 2,
            text: text("ZAU14"),
            ..Overlay::default()
        },
        Overlay {
            kind: OVERLAY_STRIP,
            first_point: 3,
            state: STRIP_HOLDS,
            text: text("HOLDS 2"),
            ..Overlay::default()
        },
    ]
}

fn overlay_trail() -> Vec<TrailPoint> {
    vec![
        TrailPoint {
            lat_e7: 413_200_000,
            lon_e7: -879_200_000,
        },
        TrailPoint {
            lat_e7: 413_300_000,
            lon_e7: -879_200_000,
        },
        TrailPoint {
            lat_e7: 413_300_000,
            lon_e7: -879_100_000,
        },
    ]
}

/// The frame of the vector `aural_events`: five events, a start, a rise, a continuing sound and two stops.
fn aural_vector() -> PresentationFrame {
    let now = 1_800_000_000_000_000_000;
    let ca = |a, b, grade, phase, stop_reason, start_ns| AuralEvent {
        kind: AURAL_CONFLICT_ALERT,
        net: NET_CONFLICT_ALERT,
        key_a: a,
        key_b: b,
        key_c: 0,
        alert_start_ns: 1_799_999_990_000_000_000,
        grade,
        phase,
        stop_reason,
        start_ns,
    };
    PresentationFrame {
        header: Header {
            minor: INTERFACE_MINOR_AURAL,
            ..header(6)
        },
        aural: vec![
            ca(0xA1B2C3, 0xD4E5F6, 3, AURAL_START, AURAL_NO_STOP, now),
            AuralEvent {
                kind: AURAL_TERRAIN,
                net: NET_TERRAIN,
                key_a: 0xA1B2C3,
                key_b: 0,
                key_c: 0,
                alert_start_ns: 1_799_999_995_000_000_000,
                grade: 3,
                phase: AURAL_RAISED,
                stop_reason: AURAL_NO_STOP,
                start_ns: now - 4_000_000_000,
            },
            AuralEvent {
                kind: AURAL_MODE_C_INTRUDER,
                net: NET_MODE_C_INTRUDER,
                key_a: 0x123456,
                key_b: 0x40000001,
                key_c: 0,
                alert_start_ns: now - 9_000_000_000,
                grade: 0,
                phase: AURAL_CONTINUING,
                stop_reason: AURAL_NO_STOP,
                start_ns: now - 9_000_000_000,
            },
            ca(
                0x111111,
                0x222222,
                2,
                AURAL_STOP,
                AURAL_STOP_ACKNOWLEDGED,
                now - 30_000_000_000,
            ),
            ca(
                0x333333,
                0x444444,
                1,
                AURAL_STOP,
                AURAL_STOP_DIVERGING,
                now - 12_000_000_000,
            ),
        ],
        ..PresentationFrame::default()
    }
}

fn vectors() -> Vec<(&'static str, PresentationFrame)> {
    let empty = PresentationFrame {
        header: header(1),
        ..PresentationFrame::default()
    };
    let one_track = PresentationFrame {
        header: header(2),
        tracks: vec![TrackRecord {
            key: 0xA1B2C3,
            key_kind: KEY_ADDRESS,
            lat_e7: 413_000_000,
            lon_e7: -879_000_000,
            altitude_ft: 11_000,
            altitude_kind: ALT_REPORTED,
            east_mmps: 120_000,
            north_mmps: -45_000,
            vertical_rate_fpm: -500,
            callsign: *b"UAL123  ",
            beacon_code: 0o1234,
            beacon_state: BEACON_CURRENT,
            source_mix: SOURCE_MIX_NOT_PROVIDED,
            doubt: DOUBT_COAST | DOUBT_UNCERTAIN,
            r95_mm: 92_600,
            meas_age_ms: 4_200,
            scope: None,
        }],
        flights: vec![FlightRecord {
            key: 0xA1B2C3,
            gufi: [7; 16],
            callsign: *b"UAL123  ",
            join: JOIN_ADDRESS,
            plan_state: 3,
            assigned_ft: 11_000,
            interim_ft: NO_ALTITUDE,
            departure: *b"KORD\0\0\0\0\0\0\0\0",
            destination: *b"KDEN\0\0\0\0\0\0\0\0",
            owner: *b"ZAU12\0\0\0",
            handoff_state: 0,
            handoff_from: [0; 8],
            handoff_to: [0; 8],
            handoff_accepted_by: [0; 8],
            pointout: 0,
            doubt: 0,
        }],
        routes: vec![RouteRecord {
            key: 0xA1B2C3,
            gufi: [7; 16],
            eta_state: ETA_STATED,
            eta_ns: 1_800_000_900_000_000_000,
            eta_fix: *b"KDEN\0\0\0\0",
            total_points: 3,
            first_point: 0,
            point_count: 2,
        }],
        route_points: vec![
            RoutePoint {
                lat_e7: 413_000_000,
                lon_e7: -879_000_000,
                ident: *b"KORD\0\0\0\0",
            },
            RoutePoint {
                lat_e7: 397_000_000,
                lon_e7: -1_048_000_000,
                ident: *b"KDEN\0\0\0\0",
            },
        ],
        ..PresentationFrame::default()
    };
    let alerts = PresentationFrame {
        header: header(3),
        alerts: vec![
            AlertRecord {
                net: NET_CONFLICT_ALERT,
                key_a: 0xA1B2C3,
                key_b: 0xD4E5F6,
                start_ns: 1_799_999_990_000_000_000,
                grade: 3,
                ack: ACK_UNACKNOWLEDGED,
                flags: FLAG_REQUIRED,
                rank: 0,
                mark_a: 0xA1B2C3,
                mark_b: 0xD4E5F6,
                margin: 250,
                msg: 0,
                key_c: 0,
                text: text("WARN UAL123/DAL45"),
                doubt: 0,
                tie: 0,
                state: 0,
            },
            AlertRecord {
                net: NET_TERRAIN,
                key_a: 0xA1B2C3,
                key_b: 0,
                start_ns: 1_799_999_995_000_000_000,
                grade: 0,
                ack: ACK_SUPPRESSED,
                flags: FLAG_REQUIRED,
                rank: 0,
                mark_a: 0xA1B2C3,
                mark_b: 0,
                margin: -1_200,
                msg: 0,
                key_c: 0,
                text: text(""),
                doubt: 1,
                tie: 0,
                state: MARK_WARNING,
            },
        ],
        statuses: vec![StatusRecord {
            rank: 0,
            kind: STATUS_FROZEN,
            subject: 0,
            flags: FLAG_REQUIRED,
            next_step: STEP_REPORT_TO_TECHNICIAN,
            msg: 85,
            text: text("PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN"),
        }],
        lists: vec![ListRow {
            list: LIST_HOLD,
            state: 1,
            ident: *b"UAL123\0\0",
            other: *b"MZZ\0\0\0\0\0",
            time_ns: 1_800_000_600_000_000_000,
            number: 90,
            msg: 0,
            text: text("UAL123 MZZ"),
        }],
        entries: vec![EntryResult {
            entry_seq: 42,
            channel: ENTRY_CHANNEL_CONSOLE,
            state: ENTRY_ACCEPTED,
            next_step: STEP_NONE,
            msg: 1,
            text: text("ACCEPTED"),
        }],
        ..PresentationFrame::default()
    };
    let scope = scope_vector();
    let aural = aural_vector();
    vec![
        ("empty", empty),
        ("one_track_one_flight", one_track),
        ("alerts_status_lists_entries", alerts),
        ("scope_picture", scope),
        ("aural_events", aural),
    ]
}

fn hex_lines(bytes: &[u8]) -> String {
    bytes.chunks(32).map(|c| hex(c) + "\n").collect::<String>()
}

fn read_hex(path: &PathBuf) -> Vec<u8> {
    let text = std::fs::read_to_string(path).unwrap();
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

// REQ: OA-DIF-001
#[test]
fn the_golden_vectors_are_the_bytes_and_digest_the_encoder_writes() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    for (name, frame) in vectors() {
        let mut bytes = Vec::new();
        let digest = encode(&frame, &mut bytes).unwrap();
        let hex_path = dir().join(format!("{name}.hex"));
        let digest_path = dir().join(format!("{name}.digest"));
        if bless {
            std::fs::create_dir_all(dir()).unwrap();
            std::fs::write(&hex_path, hex_lines(&bytes)).unwrap();
            std::fs::write(&digest_path, format!("{}\n", hex(&digest))).unwrap();
        }
        assert_eq!(read_hex(&hex_path), bytes, "{name}: bytes");
        assert_eq!(
            std::fs::read_to_string(&digest_path).unwrap().trim(),
            hex(&digest),
            "{name}: digest"
        );
        // The decoder reads the checked-in bytes back to the frame they came from.
        let (back, info) = decode(&read_hex(&hex_path)).unwrap();
        assert_eq!(back, frame, "{name}: decoded");
        assert_eq!(info.digest, digest);
        assert_eq!(info.skipped_sections, 0);
    }
}

// REQ: OA-DIF-002
#[test]
fn a_frame_of_minor_0_is_read_with_nothing_of_minor_1_in_it() {
    for name in [
        "minor_0_one_track_one_flight",
        "minor_0_alerts_status_lists_entries",
    ] {
        let bytes = read_hex(&dir().join(format!("{name}.hex")));
        let digest = std::fs::read_to_string(dir().join(format!("{name}.digest"))).unwrap();
        let (frame, info) = decode(&bytes).unwrap();
        assert_eq!(hex(&info.digest), digest.trim(), "{name}");
        assert_eq!(frame.header.minor, 0, "{name}");
        assert!(frame.tracks.iter().all(|t| t.scope.is_none()), "{name}");
        assert!(
            frame.trail_points.is_empty() && frame.inhibits.is_empty(),
            "{name}"
        );
        assert!(frame.facts.is_none(), "{name}");
        assert!(frame
            .alerts
            .iter()
            .all(|a| a.doubt == 0 && a.tie == 0 && a.state == 0));
    }
}

// REQ: OA-DIF-001
#[test]
fn the_digest_is_sha256_of_the_frame_with_its_digest_field_zero() {
    let (_, frame) = vectors().remove(1);
    let bytes = encoded(&frame);
    let mut zeroed = bytes.clone();
    zeroed[96..128].fill(0);
    let digest = oa_sha256::core::sha256::sha256(&zeroed);
    assert_eq!(&bytes[96..128], &digest[..]);
}

/// The two vectors of the section rules: the empty frame with one more section of an unknown tag
/// (200), not required and required.
fn rule_vectors() -> Vec<(&'static str, Vec<u8>)> {
    let empty = encoded(&vectors().remove(0).1);
    vec![
        (
            "unknown_optional_section",
            with_section(&empty, 200, 0, b"later"),
        ),
        (
            "unknown_required_section",
            with_section(&empty, 200, 1, b"later"),
        ),
    ]
}

// REQ: OA-DIF-002
#[test]
fn the_section_rule_vectors_decode_as_the_specification_says() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    for (name, bytes) in rule_vectors() {
        let hex_path = dir().join(format!("{name}.hex"));
        if bless {
            std::fs::write(&hex_path, hex_lines(&bytes)).unwrap();
        }
        let on_disk = read_hex(&hex_path);
        assert_eq!(on_disk, bytes, "{name}");
        match name {
            "unknown_optional_section" => {
                let (frame, info) = decode(&on_disk).unwrap();
                assert_eq!(frame, vectors().remove(0).1);
                assert_eq!(info.skipped_sections, 1);
            }
            _ => assert_eq!(
                decode(&on_disk).unwrap_err(),
                DecodeError::InterfaceVersionNotSupported(VersionReason::UnknownRequiredSection {
                    tag: 200
                })
            ),
        }
    }
}

// REQ: OA-DIF-032
#[test]
fn the_aural_vector_is_minor_2_with_eleven_sections_and_reads_back_its_five_events() {
    let bytes = read_hex(&dir().join("aural_events.hex"));
    assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 2);
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 11);
    let (frame, info) = decode(&bytes).unwrap();
    assert_eq!(info.skipped_sections, 0);
    let phases: Vec<(u8, u8)> = frame
        .aural
        .iter()
        .map(|e| (e.phase, e.stop_reason))
        .collect();
    assert_eq!(
        phases,
        [
            (AURAL_START, 0),
            (AURAL_RAISED, 0),
            (AURAL_CONTINUING, 0),
            (AURAL_STOP, AURAL_STOP_ACKNOWLEDGED),
            (AURAL_STOP, AURAL_STOP_DIVERGING)
        ]
    );
    // The other vectors state minor 1 and ten sections, as before the aural section existed.
    for name in [
        "empty",
        "one_track_one_flight",
        "alerts_status_lists_entries",
        "scope_picture",
    ] {
        let b = read_hex(&dir().join(format!("{name}.hex")));
        assert_eq!(u16::from_le_bytes([b[6], b[7]]), 1, "{name}");
        assert_eq!(
            u32::from_le_bytes(b[12..16].try_into().unwrap()),
            10,
            "{name}"
        );
    }
}
