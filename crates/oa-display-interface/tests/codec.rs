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
