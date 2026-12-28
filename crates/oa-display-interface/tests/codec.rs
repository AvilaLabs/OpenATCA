//! The codec: round trip over seeded random frames, the section-skip rules, and every named
//! refusal.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::*;
use oa_display_interface::*;

// REQ: OA-DIF-001
#[test]
fn decode_of_encode_is_the_frame_and_encode_of_decode_is_the_bytes() {
    for seed in 1..=300u64 {
        let frame = random_frame(seed);
        let bytes = encoded(&frame);
        let (back, info) = decode(&bytes).unwrap();
        assert_eq!(back, frame, "seed {seed}");
        assert_eq!(encoded(&back), bytes, "seed {seed}");
        assert_eq!(info.digest[..], bytes[96..128]);
    }
}

// REQ: OA-DIF-001
#[test]
fn a_decode_into_a_used_frame_leaves_nothing_of_the_one_before() {
    let mut into = random_frame(5);
    let other = random_frame(6);
    decode_into(&encoded(&other), &mut into).unwrap();
    assert_eq!(into, other);
}

// REQ: OA-DIF-007
#[test]
fn a_decode_of_bytes_just_encoded_gives_the_frame_the_full_decode_gives() {
    let mut into = random_frame(3);
    for seed in 1..=60u64 {
        let frame = random_frame(seed);
        let mut bytes = Vec::new();
        let digest = encode(&frame, &mut bytes).unwrap();
        let info = decode_into_encoded(&bytes, &mut into, &digest).unwrap();
        let (full, full_info) = decode(&bytes).unwrap();
        assert_eq!(into, full, "seed {seed}");
        assert_eq!(into, frame, "seed {seed}");
        assert_eq!(info, full_info, "seed {seed}");
    }
}

// REQ: OA-DIF-007
#[test]
fn a_decode_of_bytes_just_encoded_refuses_a_digest_that_is_not_theirs_and_every_other_malformation()
{
    let frame = random_frame(8);
    let mut bytes = Vec::new();
    let digest = encode(&frame, &mut bytes).unwrap();
    let mut into = PresentationFrame::default();
    let mut other = digest;
    other[0] ^= 1;
    assert_eq!(
        decode_into_encoded(&bytes, &mut into, &other).unwrap_err(),
        DecodeError::DigestMismatch
    );
    // A length that is not the bytes', and a frame cut short, are refused as before.
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(
        decode_into_encoded(&longer, &mut into, &digest).unwrap_err(),
        DecodeError::LengthMismatch
    );
    assert_eq!(
        decode_into_encoded(&bytes[..100], &mut into, &digest).unwrap_err(),
        DecodeError::TooShort
    );
    let mut magic = bytes.clone();
    magic[0] ^= 1;
    assert_eq!(
        decode_into_encoded(&magic, &mut into, &digest).unwrap_err(),
        DecodeError::BadMagic
    );
}

// REQ: OA-DIF-001
#[test]
fn the_encoded_length_is_within_the_capacity_bound() {
    for seed in 1..=50u64 {
        let f = random_frame(seed);
        let c = Capacity {
            tracks: f.tracks.len(),
            flights: f.flights.len(),
            alerts: f.alerts.len(),
            statuses: f.statuses.len(),
            lists: f.lists.len(),
            entries: f.entries.len(),
            routes: f.routes.len(),
            route_points: f.route_points.len(),
            trail_points: f.trail_points.len(),
            inhibits: f.inhibits.len(),
            overlays: f.overlays.len(),
            overlay_points: f.overlay_points.len(),
            aural: f.aural.len(),
        };
        assert!(encoded(&f).len() <= c.max_encoded_len(), "seed {seed}");
    }
}

// REQ: OA-DIF-001
#[test]
fn a_buffer_reserved_to_the_bound_is_not_grown_by_encoding() {
    let f = random_frame(9);
    let c = Capacity {
        tracks: 20,
        flights: 10,
        alerts: 12,
        statuses: 12,
        lists: 12,
        entries: 6,
        routes: 4,
        route_points: 16,
        trail_points: 320,
        inhibits: 3,
        overlays: 6,
        overlay_points: 24,
        aural: 3,
    };
    let mut out = Vec::with_capacity(c.max_encoded_len());
    let at = out.as_ptr();
    encode(&f, &mut out).unwrap();
    assert_eq!(out.capacity(), c.max_encoded_len());
    assert_eq!(out.as_ptr(), at);
}

// REQ: OA-DIF-002
#[test]
fn an_unknown_section_that_is_not_required_is_skipped_and_the_rest_is_read() {
    let frame = random_frame(11);
    let bytes = with_section(&encoded(&frame), 200, 0, b"anything at all");
    let (back, info) = decode(&bytes).unwrap();
    assert_eq!(back, frame);
    assert_eq!(info.skipped_sections, 1);
    let twice = with_section(&bytes, 201, 0x8000, &[]);
    assert_eq!(decode(&twice).unwrap().1.skipped_sections, 2);
}

// REQ: OA-DIF-002
#[test]
fn an_unknown_required_section_is_interface_version_not_supported() {
    let bytes = with_section(&encoded(&random_frame(12)), 200, 1, &[1, 2, 3]);
    let e = decode(&bytes).unwrap_err();
    assert_eq!(
        e,
        DecodeError::InterfaceVersionNotSupported(VersionReason::UnknownRequiredSection {
            tag: 200
        })
    );
    assert!(e.is_version_not_supported());
}

// REQ: OA-DIF-002
#[test]
fn a_later_major_version_is_interface_version_not_supported_before_anything_else_is_read() {
    let mut bytes = encoded(&random_frame(13));
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    // Not re-digested and not re-sized: the major version is the first thing refused.
    bytes.truncate(40);
    assert_eq!(
        decode(&bytes).unwrap_err(),
        DecodeError::TooShort,
        "a header is needed to read the version"
    );
    let mut bytes = encoded(&random_frame(13));
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    bytes[100] ^= 1;
    assert_eq!(
        decode(&bytes).unwrap_err(),
        DecodeError::InterfaceVersionNotSupported(VersionReason::MajorDiffers { found: 2 })
    );
}

// REQ: OA-DIF-002
#[test]
fn a_later_minor_version_is_read_and_the_bytes_added_to_a_record_are_skipped() {
    let mut f = random_frame(14);
    f.header.minor = 7;
    let bytes = encoded(&f);
    assert_eq!(decode(&bytes).unwrap().0, f);
    // The first track record gets two more bytes at its end, as a later minor would write them.
    let mut f = random_frame(15);
    f.tracks.truncate(1);
    if f.tracks.is_empty() {
        f.tracks.push(TrackRecord::default());
    }
    let plain = encoded(&f);
    let at = 128 + 8 + 4;
    let len = u16::from_le_bytes([plain[at], plain[at + 1]]) as usize;
    let mut longer = plain[..at + 2 + len].to_vec();
    longer.extend_from_slice(&[0xEE, 0xEE]);
    longer.extend_from_slice(&plain[at + 2 + len..]);
    longer[at..at + 2].copy_from_slice(&((len + 2) as u16).to_le_bytes());
    let body = u32::from_le_bytes(longer[132..136].try_into().unwrap()) + 2;
    longer[132..136].copy_from_slice(&body.to_le_bytes());
    redigest(&mut longer);
    assert_eq!(decode(&longer).unwrap().0, f);
}

fn refusal(mutate: impl FnOnce(&mut Vec<u8>), resign: bool) -> DecodeError {
    let mut bytes = encoded(&random_frame(21));
    mutate(&mut bytes);
    if resign {
        redigest(&mut bytes);
    }
    decode(&bytes).unwrap_err()
}

// REQ: OA-DIF-001
#[test]
fn every_malformation_is_refused_by_its_named_reason() {
    use DecodeError::*;
    assert_eq!(refusal(|b| b.truncate(100), false), TooShort);
    assert_eq!(refusal(|b| b[0] = b'X', false), BadMagic);
    assert_eq!(refusal(|b| b.push(0), false), LengthMismatch);
    assert_eq!(refusal(|b| b[40] ^= 1, false), DigestMismatch);
    assert_eq!(refusal(|b| b[96] ^= 1, false), DigestMismatch);
    assert_eq!(refusal(|b| b[12] = 5, true), SectionCountMismatch);
    assert_eq!(
        refusal(|b| b.extend_from_slice(&[1, 2, 3]), true),
        SectionHeaderTruncated
    );
    // The first section's body length, past the end.
    assert_eq!(
        refusal(
            |b| b[132..136].copy_from_slice(&u32::MAX.to_le_bytes()),
            true
        ),
        SectionOverrun {
            tag: SECTION_TRACKS
        }
    );
    // The second section's tag lowered to the first's.
    let mut bytes = encoded(&PresentationFrame::default());
    let second = 128 + 8 + 4;
    bytes[second..second + 2].copy_from_slice(&1u16.to_le_bytes());
    redigest(&mut bytes);
    assert_eq!(
        decode(&bytes).unwrap_err(),
        SectionOutOfOrder {
            tag: SECTION_TRACKS
        }
    );
    // A count that cannot fit the body.
    let mut bytes = encoded(&PresentationFrame::default());
    bytes[136..140].copy_from_slice(&1000u32.to_le_bytes());
    redigest(&mut bytes);
    assert_eq!(
        decode(&bytes).unwrap_err(),
        CountExceedsBody {
            tag: SECTION_TRACKS
        }
    );
}

fn one_of_each() -> PresentationFrame {
    let mut f = PresentationFrame::default();
    f.tracks.push(TrackRecord::default());
    f.alerts.push(AlertRecord {
        text: Text::from_str_clipped("X").0,
        ..AlertRecord::default()
    });
    f
}

// REQ: OA-DIF-001
#[test]
fn a_bad_record_or_text_or_value_is_refused_by_its_named_reason() {
    use DecodeError::*;
    let good = encoded(&one_of_each());
    // Track record: length prefix at 140, fields from 142.
    let mut b = good.clone();
    b[140..142].copy_from_slice(&10u16.to_le_bytes());
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        RecordTooShort {
            tag: SECTION_TRACKS
        }
    );
    let mut b = good.clone();
    b[140..142].copy_from_slice(&u16::MAX.to_le_bytes());
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        RecordOverrun {
            tag: SECTION_TRACKS
        }
    );
    // The key kind (byte 4 of the fields) and the altitude kind (byte 17).
    let mut b = good.clone();
    b[142 + 4] = 2;
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        ValueOutOfRange {
            tag: SECTION_TRACKS,
            field: "key_kind"
        }
    );
    let mut b = good.clone();
    b[142 + 17] = 2;
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        ValueOutOfRange {
            tag: SECTION_TRACKS,
            field: "altitude_kind"
        }
    );
    // Bytes left after the last record of a section.
    let mut f = PresentationFrame::default();
    f.tracks.push(TrackRecord::default());
    let mut b = encoded(&f);
    // Grow the first section's body by a stray byte before the second section.
    let body = u32::from_le_bytes(b[132..136].try_into().unwrap());
    let end = 136 + body as usize;
    b.insert(end, 0);
    b[132..136].copy_from_slice(&(body + 1).to_le_bytes());
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        SectionTrailingBytes {
            tag: SECTION_TRACKS
        }
    );
}

// REQ: OA-DIF-001
#[test]
fn a_text_with_a_control_byte_or_over_the_limit_is_refused() {
    let f = one_of_each();
    let bytes = encoded(&f);
    // The alert's text length byte and its one byte: find "X" at the end of the alert record.
    let at = bytes.iter().rposition(|&b| b == b'X').unwrap();
    let mut b = bytes.clone();
    b[at] = 0x07;
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        DecodeError::BadText {
            tag: SECTION_ALERTS
        }
    );
    let mut b = bytes.clone();
    b[at] = 0x80;
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        DecodeError::BadText {
            tag: SECTION_ALERTS
        }
    );
    // A text of 193 bytes: the longest text, one byte more, the record and section lengths
    // corrected so that only the text is wrong.
    let mut f = f;
    f.alerts[0].text = Text::from_str_clipped(&"A".repeat(TEXT_MAX)).0;
    let mut b = encoded(&f);
    let len_at = b.len() - 7 * 12 - 3 - TEXT_MAX - 1;
    assert_eq!(b[len_at] as usize, TEXT_MAX);
    b[len_at] += 1;
    b.insert(len_at + 1, b'A');
    let rec_at = len_at - 42;
    let rec_len = u16::from_le_bytes([b[rec_at], b[rec_at + 1]]) + 1;
    b[rec_at..rec_at + 2].copy_from_slice(&rec_len.to_le_bytes());
    let alerts_at = rec_at - 4 - 8;
    let body = u32::from_le_bytes(b[alerts_at + 4..alerts_at + 8].try_into().unwrap()) + 1;
    b[alerts_at + 4..alerts_at + 8].copy_from_slice(&body.to_le_bytes());
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        DecodeError::BadText {
            tag: SECTION_ALERTS
        }
    );
}

// REQ: OA-DIF-001
#[test]
fn a_grade_above_the_most_urgent_is_refused() {
    let mut f = PresentationFrame::default();
    f.alerts.push(AlertRecord {
        text: Text::from_str_clipped("X").0,
        ..AlertRecord::default()
    });
    let mut b = encoded(&f);
    let tail = b.len();
    // grade is byte 17 of the alert's fields; the alert is the last record of section 3, before
    // the empty sections 4 to 10 (12 bytes each: header 8 and count 4), and the alert's three bytes
    // of minor 1 follow its text.
    let alert_end = tail - 7 * 12 - 3;
    let alert_start = alert_end - (40 + 2);
    b[alert_start + 17] = 4;
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        DecodeError::ValueOutOfRange {
            tag: SECTION_ALERTS,
            field: "grade"
        }
    );
}

// REQ: OA-DIF-001
#[test]
fn text_is_printable_ascii_cut_at_the_limit() {
    let (t, clipped) = Text::from_str_clipped("ab\u{e9}\t");
    assert_eq!(t.as_str(), "ab???", "a byte outside 0x20 to 0x7E is one ?");
    assert!(!clipped);
    let (t, clipped) = Text::from_str_clipped(&"Z".repeat(TEXT_MAX + 5));
    assert_eq!(t.len(), TEXT_MAX);
    assert!(clipped);
    assert!(Text::from_wire(&[b'a'; TEXT_MAX + 1]).is_none());
    assert!(Text::from_wire(b"a\x00").is_none());
    assert_eq!(Text::from_wire(b"ok").unwrap().as_str(), "ok");
}

// REQ: OA-DIF-001
#[test]
fn a_route_that_names_more_points_than_it_has_is_refused() {
    let mut f = PresentationFrame::default();
    f.route_points.extend([RoutePoint::default(); 2]);
    f.routes.push(RouteRecord {
        total_points: 5,
        first_point: 0,
        point_count: 2,
        ..RouteRecord::default()
    });
    let mut b = encoded(&f);
    assert_eq!(decode(&b).unwrap().0, f);
    // The route is the last record of the routes section, which the three empty sections of minor 1
    // follow: a length (2), 41 bytes of fields and two points of 16. total_points is at 37.
    let at = b.len() - 36 - (2 + 41 + 32) + 2 + 37;
    b[at..at + 2].copy_from_slice(&1u16.to_le_bytes());
    redigest(&mut b);
    assert_eq!(
        decode(&b).unwrap_err(),
        DecodeError::ValueOutOfRange {
            tag: SECTION_ROUTES,
            field: "point_count"
        }
    );
}

fn aural_event() -> AuralEvent {
    AuralEvent {
        kind: AURAL_CONFLICT_ALERT,
        net: NET_CONFLICT_ALERT,
        key_a: 0xA1B2C3,
        key_b: 0xD4E5F6,
        key_c: 0,
        alert_start_ns: 1_000,
        grade: 3,
        phase: AURAL_START,
        stop_reason: AURAL_NO_STOP,
        start_ns: 2_000,
    }
}

/// Sets the header's minor, the length and the digest of encoded bytes to those of `frame` after
/// a change `f` makes to its aural events, written by hand so the encoder's own check is bypassed.
fn with_aural_body(events: &[AuralEvent]) -> Vec<u8> {
    let mut body = (events.len() as u32).to_le_bytes().to_vec();
    for e in events {
        let mut rec = vec![e.kind, e.net];
        rec.extend_from_slice(&e.key_a.to_le_bytes());
        rec.extend_from_slice(&e.key_b.to_le_bytes());
        rec.extend_from_slice(&e.key_c.to_le_bytes());
        rec.extend_from_slice(&e.alert_start_ns.to_le_bytes());
        rec.extend_from_slice(&[e.grade, e.phase, e.stop_reason]);
        rec.extend_from_slice(&e.start_ns.to_le_bytes());
        body.extend_from_slice(&(rec.len() as u16).to_le_bytes());
        body.extend_from_slice(&rec);
    }
    with_section(
        &encoded(&PresentationFrame::default()),
        SECTION_AURAL,
        0,
        &body,
    )
}

// Derivation: a frame with no aural event is the bytes of minor 1 and ten sections, as it always was;
// one with an event is minor 2 and eleven, and the aural section is not required, so a reader of
// minor 1 skips it by its tag and its flags and reads the rest.
// REQ: OA-DIF-032
#[test]
fn a_frame_states_minor_2_and_the_eleventh_section_only_while_it_has_an_aural_event() {
    let mut f = PresentationFrame::default();
    let plain = encoded(&f);
    assert_eq!(u16::from_le_bytes([plain[6], plain[7]]), 1);
    assert_eq!(u32::from_le_bytes(plain[12..16].try_into().unwrap()), 10);
    f.aural.push(aural_event());
    let with = encoded(&f);
    assert_eq!(
        u16::from_le_bytes([with[6], with[7]]),
        INTERFACE_MINOR_AURAL
    );
    assert_eq!(u32::from_le_bytes(with[12..16].try_into().unwrap()), 11);
    // The section is the last, tag 11, flags 0 (not required), count 1, one record of 33 bytes.
    let at = plain.len();
    assert_eq!(&with[at..at + 4], &[11, 0, 0, 0]);
    assert!(!section_required(SECTION_AURAL));
    assert_eq!(
        u32::from_le_bytes(with[at + 4..at + 8].try_into().unwrap()),
        4 + 2 + 33
    );
    // A reader that does not know the section reads the other ten: the same frame, one section
    // skipped. This reader is told the tag is unknown by moving the section to tag 200.
    let mut as_unknown = with.clone();
    as_unknown[at..at + 2].copy_from_slice(&200u16.to_le_bytes());
    redigest(&mut as_unknown);
    let (back, info) = decode(&as_unknown).unwrap();
    assert_eq!(info.skipped_sections, 1);
    assert!(back.aural.is_empty());
    let mut expected = f.clone();
    expected.aural.clear();
    expected.header.minor = INTERFACE_MINOR_AURAL;
    assert_eq!(back, expected);
}

// REQ: OA-DIF-032
#[test]
fn an_aural_event_is_read_back_and_a_value_outside_its_range_is_refused() {
    let good = aural_event();
    let (frame, _) = decode(&with_aural_body(&[good])).unwrap();
    assert_eq!(frame.aural, vec![good]);
    // A kind this version does not know is read.
    let unknown = AuralEvent { kind: 9, ..good };
    assert_eq!(
        decode(&with_aural_body(&[unknown])).unwrap().0.aural,
        vec![unknown]
    );
    let refused = |e: AuralEvent, field: &'static str| {
        assert_eq!(
            decode(&with_aural_body(&[e])).unwrap_err(),
            DecodeError::ValueOutOfRange {
                tag: SECTION_AURAL,
                field
            },
            "{field}"
        );
    };
    refused(AuralEvent { kind: 0, ..good }, "kind");
    refused(AuralEvent { grade: 4, ..good }, "grade");
    refused(AuralEvent { phase: 4, ..good }, "phase");
    // A stop says why, and only a stop does.
    refused(
        AuralEvent {
            phase: AURAL_STOP,
            ..good
        },
        "stop_reason",
    );
    refused(
        AuralEvent {
            stop_reason: AURAL_STOP_DIVERGING,
            ..good
        },
        "stop_reason",
    );
    refused(
        AuralEvent {
            phase: AURAL_STOP,
            stop_reason: 4,
            ..good
        },
        "stop_reason",
    );
    let stop = AuralEvent {
        phase: AURAL_STOP,
        stop_reason: AURAL_STOP_ALERT_CLOSED,
        ..good
    };
    assert_eq!(
        decode(&with_aural_body(&[stop])).unwrap().0.aural,
        vec![stop]
    );
    // A record shorter than its fields is refused, and bytes after them (a later minor) are skipped.
    let whole = with_aural_body(&[good]);
    let at = whole.len() - 33 - 2 - 4;
    let (head, body) = whole.split_at(at);
    let _ = head;
    let mut shorter = body.to_vec();
    shorter[4..6].copy_from_slice(&32u16.to_le_bytes());
    shorter.truncate(shorter.len() - 1);
    let base = encoded(&PresentationFrame::default());
    assert_eq!(
        decode(&with_section(&base, SECTION_AURAL, 0, &shorter)).unwrap_err(),
        DecodeError::RecordTooShort { tag: SECTION_AURAL }
    );
    let mut longer = body.to_vec();
    longer[4..6].copy_from_slice(&36u16.to_le_bytes());
    longer.extend_from_slice(&[0xEE; 3]);
    let (frame, _) = decode(&with_section(&base, SECTION_AURAL, 0, &longer)).unwrap();
    assert_eq!(frame.aural, vec![good]);
}

// Derivation: the emergency-code alert (net 10, grade 0) and its kind 4 sound are carried as any
// other: the alert's `key_b` (the code), its `state` (the sources) and its text come back as sent,
// and the event is read back with kind 4 and grade 0.
// REQ: OA-DIF-045
#[test]
fn an_emergency_code_alert_and_its_sound_are_read_back_as_sent() {
    let mut f = PresentationFrame::default();
    f.alerts.push(AlertRecord {
        net: NET_EMERGENCY_CODE,
        key_a: 0xABCDEF,
        key_b: 0o7700,
        start_ns: 4,
        grade: 0,
        flags: FLAG_REQUIRED,
        mark_a: 0xABCDEF,
        margin: NO_MARGIN,
        state: EMERGENCY_SOURCE_CODE | EMERGENCY_SOURCE_ADSB,
        text: Text::from_str_clipped("ABCDEF EMERGENCY 7700").0,
        ..AlertRecord::default()
    });
    f.aural.push(AuralEvent {
        kind: AURAL_EMERGENCY_CODE,
        net: NET_EMERGENCY_CODE,
        key_a: 0xABCDEF,
        key_b: 0o7700,
        alert_start_ns: 4,
        grade: 0,
        phase: AURAL_START,
        stop_reason: AURAL_NO_STOP,
        start_ns: 9,
        ..AuralEvent::default()
    });
    let (back, _) = decode(&encoded(&f)).unwrap();
    assert_eq!(back.alerts, f.alerts);
    assert_eq!(back.aural, f.aural);
    assert_eq!((NET_EMERGENCY_CODE, AURAL_EMERGENCY_CODE), (10, 4));
}

// Derivation: a frame with no marked emergency carries no section of them and is of the minor it
// was; with two, the minor is 3, both decode as given, and a reader of the frame with them
// removed gets the same bytes as before.
// REQ: OA-CA-094, OA-CA-098
#[test]
fn the_emergency_section_is_there_only_with_an_emergency_and_round_trips() {
    let plain = random_frame(4);
    let before = encoded(&plain);
    let record = |id: u32| EmergencyRecord {
        id,
        flags: EMERGENCY_OF_FLIGHT | EMERGENCY_ON_TRACK,
        key: 0x00ac_0001,
        alert_key: 0x00ac_0001,
        gufi: [7; 16],
        callsign: *b"ABC101\0\0",
        marked_by: *b"SECTOR1\0",
        marked_ns: 5,
        lat_e7: 410_000_000,
        lon_e7: -870_000_000,
        position_ns: 6,
        alt_ft: 12_000,
        was: *b"DAL202\0\0",
        found_ns: 9,
        possible: 2,
        to: *b"ZKC\0\0\0\0\0",
        pass: *b"UAL101\0\0",
        more_passes: 1,
        plans: 2,
        aircraft_type: EmergencyText {
            at_ns: i64::MIN,
            by: [0; 8],
            text: Text::from_str_clipped("B738").0,
        },
        nature: EmergencyText {
            at_ns: 7,
            by: *b"SECTOR2\0",
            text: Text::from_str_clipped("SMOKE").0,
        },
        wishes: EmergencyText {
            at_ns: i64::MIN,
            ..EmergencyText::default()
        },
        fuel_minutes: EmergencyNumber {
            value: 45,
            at_ns: 8,
            by: *b"SECTOR1\0",
        },
        persons: EmergencyNumber {
            value: NOT_OBTAINED,
            at_ns: i64::MIN,
            by: [0; 8],
        },
    };
    let mut frame = plain.clone();
    frame.emergencies = vec![record(1), record(2)];
    let bytes = encoded(&frame);
    let (mut back, info) = decode(&bytes).unwrap();
    assert_eq!(back.header.minor, INTERFACE_MINOR_EMERGENCIES);
    back.header.minor = frame.header.minor;
    assert_eq!(back, frame);
    assert_eq!(info.skipped_sections, 0);
    let mut again = back;
    again.emergencies.clear();
    assert_eq!(encoded(&again), before);
    frame.emergencies = vec![record(0)];
    assert!(decode(&encoded(&frame)).is_err());

    // Each limit is taken and one past it refused by the field's name.
    let refused = |records: Vec<EmergencyRecord>| {
        let mut f = plain.clone();
        f.emergencies = records;
        match decode(&encoded(&f)) {
            Ok(_) => None,
            Err(DecodeError::ValueOutOfRange { field, .. }) => Some(field),
            Err(other) => Some(other.reason()),
        }
    };
    assert_eq!(refused((1..=32).map(record).collect()), None);
    assert_eq!(refused((1..=33).map(record).collect()), Some("emergencies"));
    let with = |set: &dyn Fn(&mut EmergencyRecord)| {
        let mut r = record(1);
        set(&mut r);
        refused(vec![r])
    };
    assert_eq!(with(&|r| r.fuel_minutes.value = EMERGENCY_FUEL_MAX), None);
    assert_eq!(
        with(&|r| r.fuel_minutes.value = EMERGENCY_FUEL_MAX + 1),
        Some("fuel_minutes")
    );
    assert_eq!(
        with(&|r| r.persons.value = EMERGENCY_PERSONS_MAX + 1),
        Some("persons")
    );
    // Every bit of the flag byte has a meaning.
    assert_eq!(with(&|r| r.flags = 255), None);
    assert_eq!(with(&|r| r.lat_e7 = 900_000_001), Some("lat_e7"));
    assert_eq!(with(&|r| r.lon_e7 = -1_800_000_001), Some("lon_e7"));
}

// A decoder keeps an overlay of a kind it does not know as it was sent, so one built before the
// position and sector lists reads a frame that has them.
// REQ: OA-DIF-066
#[test]
fn an_overlay_of_an_unknown_kind_is_kept_as_sent() {
    let mut frame = one_of_each();
    let mut unknown = frame.overlays.first().copied().unwrap_or_default();
    (unknown.kind, unknown.point_count) = (200, 0);
    (unknown.a, unknown.id, unknown.other) = (7, *b"POS7\0\0\0\0", *b"ZAU25\0\0\0");
    frame.overlays.push(unknown);
    let mut bytes = Vec::new();
    encode(&frame, &mut bytes).expect("encoded");
    let (back, _) = decode(&bytes).expect("decoded");
    assert_eq!(back.overlays, frame.overlays);
}
