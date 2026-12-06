//! The `PO` tag of the scope: which position's frame carries it, from which point-outs, and that a
//! frame with none open is the frame it was.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::commands::PendingPointOut;
use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};

const ONE: [u8; 8] = *b"SECTOR1\0";
const TWO: [u8; 8] = *b"SECTOR2\0";
const THREE: [u8; 8] = *b"SECTOR3\0";
const ADDRESS: u32 = 0x123456;

fn open(address: u32) -> PendingPointOut {
    PendingPointOut {
        address,
        from: ONE,
        to: TWO,
    }
}

/// One frame of one track under the scope `unit`, with the sectors `held` when given and the
/// point-outs `pending`: the digest and the data-block text rows.
fn frame(
    unit: Option<[u8; 8]>,
    held: Option<Vec<[u8; 8]>>,
    pending: Option<Vec<PendingPointOut>>,
) -> ([u8; 32], Vec<String>) {
    let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
    profile.scope_unit = unit;
    let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile).unwrap();
    set_scope_sectors(&mut s, held);
    if let Some(pending) = pending {
        set_pointout_pending(&mut s, pending);
    }
    let mut selector = |track: &ObservedTrack, _| {
        Ok(TrafficBlockPolicy {
            address: track.address,
            detail: TrafficBlockDetail::AltitudeOnly,
            flight_callsign: None,
            ground: oa_display::core::traffic::TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: Some(ONE),
        })
    };
    // The track is drawn from its third report; the frame is the last of three.
    let mut out = None;
    for step in 1..=3_i64 {
        let time = SECOND_NS * step;
        surveillance_begin(&mut s, time).unwrap();
        let event = position_with(
            time,
            ADDRESS,
            step.unsigned_abs(),
            -870_000_000,
            10_000,
            Some(30_000),
        );
        surveillance_event(&mut s, &event).unwrap();
        out = Some(
            surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )
            .unwrap(),
        );
    }
    let out = out.unwrap();
    let rows = (0..s.scope.list.texts.x.len())
        .filter(|&i| s.scope.list.texts.layer.get(i) == Some(&LAYER_BLOCK))
        .filter_map(|i| {
            let start = *s.scope.list.texts.start.get(i)? as usize;
            let len = *s.scope.list.texts.len.get(i)? as usize;
            s.scope.list.text.get(start..start + len).map(str::to_owned)
        })
        .collect();
    (out.frame_sha256, rows)
}

fn tags(rows: &[String]) -> usize {
    rows.iter().filter(|row| row.as_str() == "PO").count()
}

// REQ: OA-DSP-141
#[test]
fn the_sending_and_the_receiving_scope_carry_the_tag_and_no_other() {
    let (base, base_rows) = frame(Some(ONE), None, None);
    assert_eq!(tags(&base_rows), 0);
    for (who, expect) in [(ONE, 1), (TWO, 1), (THREE, 0)] {
        let (digest, rows) = frame(Some(who), None, Some(vec![open(ADDRESS)]));
        assert_eq!(tags(&rows), expect, "scope {who:?}");
        if expect == 1 {
            assert_ne!(digest, frame(Some(who), None, None).0, "{who:?} differs");
            assert_eq!(rows.len(), frame(Some(who), None, None).1.len() + 1);
        } else {
            assert_eq!(
                digest,
                frame(Some(who), None, None).0,
                "{who:?} is as before"
            );
        }
    }
    // The frame of a scope with a point-out set and cleared is the frame of one never given any.
    assert_eq!(frame(Some(ONE), None, Some(Vec::new())).0, base);
}

// REQ: OA-DSP-141
#[test]
fn a_scope_with_no_position_and_a_point_out_of_another_aircraft_draw_nothing() {
    let (none, _) = frame(None, None, None);
    let (digest, rows) = frame(None, None, Some(vec![open(ADDRESS)]));
    assert_eq!((digest, tags(&rows)), (none, 0));
    let (plain, _) = frame(Some(ONE), None, None);
    let (digest, rows) = frame(Some(ONE), None, Some(vec![open(ADDRESS + 1)]));
    assert_eq!((digest, tags(&rows)), (plain, 0));
}

// REQ: OA-DSP-141
#[test]
fn the_sectors_a_position_holds_decide_the_tag_in_place_of_the_scope_unit() {
    // The sectors held name SECTOR2: the receiving position, whatever the profile's unit.
    let (_, rows) = frame(Some(THREE), Some(vec![TWO]), Some(vec![open(ADDRESS)]));
    assert_eq!(tags(&rows), 1);
    // Held sectors that are neither party draw none, even when the unit is a party.
    let (_, rows) = frame(Some(ONE), Some(vec![THREE]), Some(vec![open(ADDRESS)]));
    assert_eq!(tags(&rows), 0);
}
