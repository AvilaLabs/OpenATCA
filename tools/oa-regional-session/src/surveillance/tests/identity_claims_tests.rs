//! The identity claims from a position report to the drawn block (OA-TRK-448, OA-DSP-173).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

fn session() -> Surveillance {
    surveillance_new(test_model(), test_config(100.0)).expect("session")
}

fn row_texts(s: &Surveillance) -> Vec<String> {
    surveillance_text_rows(s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect()
}

const LAT: i32 = 410_000_000;
const LON: i32 = -870_000_000;

/// One report of `address` at the second `t`, at `lat_e7` and the shared longitude, carrying
/// `callsign` when given.
fn report(t: i64, address: u32, lat_e7: i32, callsign: Option<&str>) -> NormalizedEvent {
    let time = t * SECOND_NS;
    let mut event = position(time, time, address, u64::from(address) * 100 + t as u64);
    event.identity.flight_gufi = u128::from(address);
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        track_callsign,
        ..
    } = &mut event.kind
    {
        *latitude_e7 = lat_e7;
        *longitude_e7 = LON;
        *track_callsign = callsign.map(|text| {
            let mut out = [0u8; 8];
            out[..text.len()].copy_from_slice(text.as_bytes());
            out
        });
    }
    event
}

// Eight aircraft report each second for 12 s through `surveillance_event`; the frame at 12 s is
// drawn with their blocks in address order. Derivation of what each block shows:
// - 0x111111 jumps 5.5 km in 1 s at 10 s (over 1 NM and over 1,000 kt) and is back at 11 s, within
//   30 s: `ADR?`, its block `200`, `ADR?`.
// - 0x222222 changes UAL100 to DAL200 at 6 s and back at 9 s, within 60 s: `CS?` on a full block,
//   which draws the hex address in place of the callsign, then its altitude, tag and vertical line.
// - 0x333331 and 0x333332 hold SWA555 66 km apart, neither military: `CS2?` on both.
// - 0x555551 and 0x555552 hold TEST, which is no callsign shape: no tag.
// - 0xAE0001 and 0xAE0002 hold RCH123 110 m apart, both military: a formation, no tag (their `CA`
//   is the conflict alert for two aircraft 110 m apart, not an identity claim).
// REQ: OA-TRK-448, OA-DSP-173
#[test]
fn the_claims_reach_the_drawn_blocks_of_the_aircraft_that_make_them_and_no_other() {
    let mut s = session();
    for t in 1..=12_i64 {
        let time = t * SECOND_NS;
        surveillance_begin(&mut s, time).unwrap();
        let mut events = vec![
            // ADR?: out 5.5 km in 1 s at second 10 and back at second 11.
            report(t, 0x111111, LAT + if t == 10 { 500_000 } else { 0 }, None),
            // CS?: the callsign changes at 6 and changes back at 9.
            report(
                t,
                0x222222,
                LAT + 1_000_000,
                Some(match t {
                    6..=8 => "DAL200",
                    _ => "UAL100",
                }),
            ),
            // CS2?: two non-military addresses, 66 km apart.
            report(t, 0x333331, LAT + 2_000_000, Some("SWA555")),
            report(t, 0x333332, LAT + 2_600_000, Some("SWA555")),
            // A formation: two military addresses 110 m apart.
            report(t, 0xAE0001, LAT - 1_000_000, Some("RCH123")),
            report(t, 0xAE0002, LAT - 1_000_000 + 10, Some("RCH123")),
            // A placeholder callsign on two addresses 66 km apart.
            report(t, 0x555551, LAT - 2_000_000, Some("TEST")),
            report(t, 0x555552, LAT - 2_600_000, Some("TEST")),
        ];
        for e in events.drain(..) {
            surveillance_event(&mut s, &e).unwrap();
        }
        let mut policy = |track: &ObservedTrack, _: Option<TrackCallsignEvidence>| {
            Ok(oa_display::core::traffic::TrafficBlockPolicy {
                address: track.address,
                detail: if track.address == 0x222222 {
                    oa_display::core::traffic::TrafficBlockDetail::Full
                } else {
                    oa_display::core::traffic::TrafficBlockDetail::AltitudeOnly
                },
                flight_callsign: (track.address == 0x222222).then_some(*b"UAL100\0\0"),
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                identity_claims: 0,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        surveillance_finish_with_traffic_policy_and_track_period(
            &mut s,
            None,
            true,
            None,
            &mut policy,
            SECOND_NS,
        )
        .unwrap();
    }
    let rows = row_texts(&s);
    // OA-DSP-145: the session scope draws no character the font lacks, `CA!!` among them.
    for ch in rows
        .iter()
        .flat_map(|row| row.chars())
        .filter(|c| *c != ' ')
    {
        assert_ne!(
            oa_display::font::strokes_of(ch),
            oa_display::font::MISSING,
            "no glyph for {ch:?}"
        );
    }
    let first = rows
        .iter()
        .position(|row| row == "DASHED LOW BOUNDARY")
        .expect("the key")
        + 1;
    let last = rows
        .iter()
        .position(|row| row.starts_with("NOT PROVIDED"))
        .expect("the notice");
    assert_eq!(
        rows[first..last],
        [
            "200", "ADR?", "222222", "200", "CS?", "KE6 015", "200", "CS2?", "200", "CS2?", "200",
            "200", "CA!!", "200", "CA!!", "200"
        ]
    );
}
