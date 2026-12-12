use super::{adapt_recorded_frames, RecordedAdaptation, RecordedFrame};
use crate::recordings_reader::RecordingCounts;
use crate::recordings_reader::RecordingSource;
use oa_adsb::{encode_payload, reports_push, Reports};

/// Valid ordinary ADS-B fields shared by unit-test row fixtures.
pub fn valid_adsb_row(time_ns: i64, icao: u32, lat_e7: i32, lon_e7: i32) -> oa_adsb::Row {
    oa_adsb::Row {
        time_ns,
        icao,
        lat_e7,
        lon_e7,
        baro_alt_ft: 35_000,
        gs_dkt: 4_500,
        track_ddeg: 900,
        vrate_fpm: 0,
        nic: 8,
        nac_p: 9,
        nac_v: 2,
        sil: 3,
        version: 2,
        source: 0,
        ..oa_adsb::ROW_EMPTY
    }
}

/// Build one encoded-row fixture. Row vector order is the source ordinal order retained by
/// the decoder; the frame metadata parameters remain explicit for cross-stream tests.
pub fn adsb_frame(
    version: u8,
    stream_index: u8,
    sequence: u64,
    receipt_ns: i64,
    mono_ns: Option<u64>,
    byte_offset: u64,
    rows: &[oa_adsb::Row],
) -> Result<RecordedFrame, String> {
    match (version, mono_ns) {
        (1, None) | (2, Some(_)) => {}
        _ => return Err("synthetic ADS-B frame version/clock mismatch".into()),
    }
    if rows.is_empty() {
        return Err("synthetic ADS-B frame needs at least one row".into());
    }
    let mut reports = Reports::default();
    for row in rows {
        reports_push(&mut reports, row);
    }
    let mut payload = Vec::new();
    encode_payload(&mut payload, &reports, 0, rows.len())
        .map_err(|_| "synthetic ADS-B payload encode failed")?;
    Ok(RecordedFrame {
        source: RecordingSource::Adsb,
        stream_index,
        receipt_ns,
        sequence,
        jms_timestamp_ms: receipt_ns / 1_000_000,
        mono_ns,
        oaf_flags: oa_feed::FLAG_BYTES,
        byte_offset,
        skipped_before: 0,
        kind: oa_feed::Kind::Message,
        payload,
    })
}

/// Serialize a fixture using its OAF1/OAF2 clock fields without changing row order.
pub fn encode_adsb_frame(frame: &RecordedFrame) -> Result<Vec<u8>, String> {
    let header_len = if frame.mono_ns.is_some() {
        oa_feed::HEADER_LEN_V2
    } else {
        oa_feed::HEADER_LEN
    };
    let mut bytes = vec![0u8; header_len + frame.payload.len() + oa_feed::TRAILER_LEN];
    let written = match frame.mono_ns {
        Some(mono_ns) => oa_feed::encode_frame_mono(
            &mut bytes,
            frame.kind as u8,
            frame.oaf_flags,
            frame.sequence,
            frame.receipt_ns,
            frame.jms_timestamp_ms,
            mono_ns,
            &frame.payload,
        ),
        None => oa_feed::encode_frame(
            &mut bytes,
            frame.kind as u8,
            frame.oaf_flags,
            frame.sequence,
            frame.receipt_ns,
            frame.jms_timestamp_ms,
            &frame.payload,
        ),
    }
    .ok_or_else(|| "synthetic OAF frame encode failed".to_owned())?;
    bytes.truncate(written);
    Ok(bytes)
}

pub struct RawGroundScenario {
    pub frames: Vec<crate::recordings_reader::RecordedFrame>,
    pub cutoffs: [i64; 7],
    pub addresses: Vec<u32>,
    pub ground_rows: usize,
    pub pair: [u32; 2],
    pub blocked_receipt: i64,
    pub ground_receipt: i64,
    pub clear_receipt: i64,
}

pub fn raw_ground_scenario(seed: u8) -> Result<RawGroundScenario, String> {
    let base = 1_800_000_000_000_000_000i64;
    let lag_ns = i64::from(seed + 1) * 10_000_000;
    let pair = [
        0x123450 + u32::from(seed) * 2,
        0x123451 + u32::from(seed) * 2,
    ];
    let stream = seed % 3;
    let version = if seed % 2 == 0 { 1 } else { 2 };
    let frame = |sequence: u64, receipt_ns: i64, rows: &[oa_adsb::Row]| {
        adsb_frame(
            version,
            stream,
            sequence,
            receipt_ns,
            (version == 2).then_some(sequence),
            sequence.saturating_mul(16_384),
            rows,
        )
    };
    let position_rows = |receipt_ns: i64| {
        let mut rows = pair.map(|address| {
            let mut row = valid_adsb_row(receipt_ns - lag_ns, address, 410_000_000, -870_000_000);
            row.gs_dkt = 194;
            row
        });
        if seed % 2 != 0 {
            rows.reverse();
        }
        rows
    };
    let ground_receipt = base + 4 * crate::limits::SECOND_NS;
    let blocked_receipt = ground_receipt + crate::limits::SECOND_NS;
    let clear_receipt = blocked_receipt + crate::limits::SECOND_NS;
    let ground_addresses = (0..32u32)
        .map(|index| 0x200000 + (index * 17 + u32::from(seed)) % 32)
        .collect::<Vec<_>>();
    let mut addresses = ground_addresses.clone();
    addresses.extend(pair);
    let grounds = ground_addresses
        .iter()
        .copied()
        .map(|address| oa_adsb::Row {
            flags: oa_adsb::F_GROUND,
            baro_alt_ft: oa_adsb::NONE_I32,
            gs_dkt: 100,
            ..valid_adsb_row(base - lag_ns, address, 0, 0)
        })
        .collect::<Vec<_>>();
    let mut overfull = (0..crate::session::MAX_EVENTS_PER_RECEIPT)
        .map(|offset| {
            let address = 0x300000 + u32::try_from(offset).map_err(|_| "address overflow")?;
            addresses.push(address);
            Ok(valid_adsb_row(
                blocked_receipt - lag_ns,
                address,
                410_000_000,
                -870_000_000,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let position_a = valid_adsb_row(blocked_receipt - lag_ns, pair[0], 410_000_000, -870_000_000);
    if seed % 2 == 0 {
        overfull.insert(0, position_a);
    } else {
        overfull.push(position_a);
    }
    // A ground flag at 300 kt (3000 dkt) contradicts itself, so it is published as
    // GroundUnknown clearing evidence.
    let clear_a = oa_adsb::Row {
        flags: oa_adsb::F_GROUND,
        baro_alt_ft: oa_adsb::NONE_I32,
        gs_dkt: 3_000,
        ..valid_adsb_row(clear_receipt - lag_ns, pair[0], 410_000_000, -870_000_000)
    };
    let frames = vec![
        frame(1, base, &grounds)?,
        frame(
            2,
            base + crate::limits::SECOND_NS,
            &position_rows(base + crate::limits::SECOND_NS),
        )?,
        frame(
            3,
            base + 2 * crate::limits::SECOND_NS,
            &position_rows(base + 2 * crate::limits::SECOND_NS),
        )?,
        frame(
            4,
            base + 3 * crate::limits::SECOND_NS,
            &position_rows(base + 3 * crate::limits::SECOND_NS),
        )?,
        frame(
            5,
            ground_receipt,
            &[oa_adsb::Row {
                flags: oa_adsb::F_GROUND,
                baro_alt_ft: oa_adsb::NONE_I32,
                gs_dkt: 100,
                ..valid_adsb_row(ground_receipt - lag_ns, pair[0], 0, 0)
            }],
        )?,
        frame(6, blocked_receipt, &overfull)?,
        frame(
            7,
            clear_receipt,
            &[clear_a, position_rows(clear_receipt)[1]],
        )?,
    ];
    Ok(RawGroundScenario {
        frames,
        cutoffs: [
            base,
            base + crate::limits::SECOND_NS,
            base + 2 * crate::limits::SECOND_NS,
            base + 3 * crate::limits::SECOND_NS,
            ground_receipt,
            blocked_receipt,
            clear_receipt,
        ],
        addresses,
        ground_rows: ground_addresses.len(),
        pair,
        blocked_receipt,
        ground_receipt,
        clear_receipt,
    })
}

pub fn sfdps_short_codes_adaptation() -> (RecordedAdaptation, i64) {
    let xml = br#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="AH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><departure><runwayPositionAndTime><runwayTime><actual time="2030-01-02T03:00:00Z"/></runwayTime></runwayPositionAndTime></departure><controllingUnit unitIdentifier="???"/></flight></message><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><controllingUnit unitIdentifier="ZXX" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#;
    let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z").unwrap();
    let receipt_ns = receipt_ms
        .checked_mul(1_000_000)
        .unwrap()
        .checked_add(1)
        .unwrap();
    let frame = RecordedFrame {
        source: RecordingSource::Sfdps,
        stream_index: 0,
        receipt_ns,
        sequence: 1,
        jms_timestamp_ms: receipt_ms,
        mono_ns: None,
        oaf_flags: 0,
        byte_offset: 0,
        skipped_before: 0,
        kind: oa_feed::Kind::Message,
        payload: xml.to_vec(),
    };
    let payload_len = u64::try_from(frame.payload.len()).unwrap();
    let counts = RecordingCounts {
        total_frames: 1,
        total_bytes: payload_len,
        total_decoded_bytes: payload_len,
        ..RecordingCounts::default()
    };
    (
        // 16 events: the two messages make 8 operations before liveness and one liveness operation
        // each (OA-REG-002) after, 10 in all; the cap was 8 when each made fewer.
        adapt_recorded_frames(&[frame], counts, 16, *b"ZAU1").unwrap(),
        receipt_ns,
    )
}

/// One SFDPS message of the flight `11111111-2222-3333-4444-555555555555` (centre ZXX, address
/// ABCDEF, plan FP7) carrying a filed route text and, when given, a requested altitude and an
/// assigned altitude in feet.
pub fn sfdps_route_text_adaptation(
    route: &str,
    requested_ft: Option<i32>,
    assigned_ft: Option<i32>,
) -> (RecordedAdaptation, i64) {
    let altitude = |name: &str, ft: Option<i32>| {
        ft.map_or_else(String::new, |ft| {
            format!(r#"<{name}><simple uom="FEET">{ft}.0</simple></{name}>"#)
        })
    };
    let xml = format!(
        r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><agreed><route nasRouteText="{route}"/></agreed>{}{}<controllingUnit unitIdentifier="ZXX" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#,
        altitude("requestedAltitude", requested_ft),
        altitude("assignedAltitude", assigned_ft),
    );
    let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z").unwrap();
    let receipt_ns = receipt_ms
        .checked_mul(1_000_000)
        .unwrap()
        .checked_add(1)
        .unwrap();
    let frame = RecordedFrame {
        source: RecordingSource::Sfdps,
        stream_index: 0,
        receipt_ns,
        sequence: 1,
        jms_timestamp_ms: receipt_ms,
        mono_ns: None,
        oaf_flags: 0,
        byte_offset: 0,
        skipped_before: 0,
        kind: oa_feed::Kind::Message,
        payload: xml.into_bytes(),
    };
    let payload_len = u64::try_from(frame.payload.len()).unwrap();
    let counts = RecordingCounts {
        total_frames: 1,
        total_bytes: payload_len,
        total_decoded_bytes: payload_len,
        ..RecordingCounts::default()
    };
    (
        adapt_recorded_frames(&[frame], counts, 8, *b"ZAU1").unwrap(),
        receipt_ns,
    )
}

pub fn adapt_no_baro_rows(rows: &[oa_adsb::Row], receipts: &[i64]) -> RecordedAdaptation {
    let frames: Vec<_> = rows
        .iter()
        .zip(receipts)
        .enumerate()
        .map(|(index, (row, &receipt_ns))| {
            adsb_frame(
                1,
                0,
                u64::try_from(index).expect("small fixture index") + 1,
                receipt_ns,
                None,
                u64::try_from(index).expect("small fixture index") * 4096,
                core::slice::from_ref(row),
            )
            .expect("no-baro source row encodes")
        })
        .collect();
    let total_decoded_bytes = frames
        .iter()
        .map(|frame| u64::try_from(frame.payload.len()).expect("payload length"))
        .sum();
    adapt_recorded_frames(
        &frames,
        RecordingCounts {
            total_decoded_bytes,
            ..RecordingCounts::default()
        },
        16,
        *b"ZAU1",
    )
    .expect("no-baro rows adapt")
}
