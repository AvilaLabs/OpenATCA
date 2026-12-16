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
    vec![
        ("empty", empty),
        ("one_track_one_flight", one_track),
        ("alerts_status_lists_entries", alerts),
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
