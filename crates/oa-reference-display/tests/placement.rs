//! The report says what the draw put on the scope of an `ALT`, `RTE` or `SUA` tag (OA-DIF-015): the
//! frames go through the display's own draw, with its own list of the aircraft that have no block and
//! its own placing, and the report is held against the tags in the picture.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::project::{projection_new, unproject, Projection};
use oa_display::core::scene::Layers;
use oa_display::core::traffic::{FLASH_HALF_PERIOD_NS, LAYER_BLOCK, NO_IDENT, NO_REACQ, NO_U16};
use oa_display_interface as dif;
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;
use oa_reference_display::setup::{scope_top_inset_px, ScopeProfile, ScopeView};

const VIEW: ScopeView = ScopeView {
    centre_lat_e7: 410_000_000,
    centre_lon_e7: -870_000_000,
    range_nm: 60.0,
};
const WIDTH: u32 = 1_200;
const HEIGHT: u32 = 604;
/// The nets whose alert is shown by a tag on the block, with the tag.
const TAGS: [(u8, &str); 3] = [
    (dif::NET_LEVEL_BUST, "ALT"),
    (dif::NET_ROUTE_CONFORMANCE, "RTE"),
    (dif::NET_SPECIAL_USE_AIRSPACE, "SUA"),
];
const YES: (u8, u8) = (dif::OUTCOME_PRESENTED, dif::REASON_NONE);
const NOT_DRAWN: (u8, u8) = (dif::OUTCOME_NOT_PRESENTED, dif::REASON_NOT_DRAWN);
const OFF_AREA: (u8, u8) = (dif::OUTCOME_NOT_PRESENTED, dif::REASON_OFF_AREA);

fn display() -> Display {
    let model = empty_model(Meta {
        nasr_effective: 20_261_101,
        cifp_cycle: 2_611,
        artcc: "TEST".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    Display::new(&DisplaySetup {
        snapshot: &oa_airspace::snapshot::encode(&model).unwrap(),
        view: VIEW,
        profile: ScopeProfile {
            max_tracks: 1_024,
            max_open_alerts: 64,
            render_scope: true,
            frame_width: WIDTH,
            frame_height: HEIGHT,
            map_layers: Layers {
                own_boundary: false,
                neighbour_boundaries: false,
                high_airways: false,
                low_airways: false,
                vors: false,
                airports: false,
                fixes: false,
                labels: false,
                rings: false,
            },
            ifr_airports_only: false,
            fixes_to_view_range: false,
            scope_unit: None,
            furniture: false,
            pitch_um: None,
            distance_mm: None,
            weather_cells: 0,
        },
        msaw_marker_budget: 0,
    })
    .unwrap()
}

/// The rows above the radar picture, and the projection the display draws with.
fn projection() -> (i32, Projection) {
    let inset = scope_top_inset_px(&TEXT_SIZES_TODAY, HEIGHT).unwrap();
    let projection = projection_new(
        VIEW.centre_lat_e7,
        VIEW.centre_lon_e7,
        VIEW.range_nm,
        WIDTH,
        HEIGHT,
        inset,
    )
    .unwrap();
    (i32::try_from(inset).unwrap(), projection)
}

/// An aircraft at a pixel of the scope, with a detail and doubts.
fn aircraft(key: u32, (x, y): (i32, i32), detail: u8, flags: u16) -> dif::TrackRecord {
    let (lat_e7, lon_e7) = unproject(&projection().1, x * 16, y * 16).unwrap();
    dif::TrackRecord {
        key,
        lat_e7,
        lon_e7,
        scope: Some(dif::ScopeTarget {
            // A symbol alone is an aircraft whose altitude is not known.
            alt_ft: if detail == dif::DETAIL_SYMBOL_ONLY {
                dif::SCOPE_NO_ALT
            } else {
                27_000
            },
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            reacq_age_s: NO_REACQ,
            ident: NO_IDENT,
            detail,
            flags,
            ..dif::ScopeTarget::default()
        }),
        ..dif::TrackRecord::default()
    }
}

/// The middle of the radar picture.
fn middle() -> (i32, i32) {
    let (top, _) = projection();
    (600, (top + HEIGHT as i32) / 2)
}

/// A symbol every 30 px over the whole picture: 11 px between two symbols' boxes, less than any
/// block is wide or high, so no block has a place.
fn crowd() -> Vec<dif::TrackRecord> {
    let (top, _) = projection();
    let mut out = Vec::new();
    for y in (top + 10..HEIGHT as i32 - 5).step_by(30) {
        for x in (10..WIDTH as i32 - 5).step_by(30) {
            let key = 1_000 + u32::try_from(out.len()).unwrap();
            out.push(aircraft(key, (x, y), dif::DETAIL_ALTITUDE_ONLY, 0));
        }
    }
    out
}

/// A frame of `tracks` in one half of the flash, with an alert of each net on each of `alerted`.
fn frame(
    mut tracks: Vec<dif::TrackRecord>,
    alerted: &[u32],
    flash_out: bool,
) -> dif::PresentationFrame {
    tracks.sort_by_key(|track| track.key);
    let time_ns = if flash_out { FLASH_HALF_PERIOD_NS } else { 0 };
    let mut frame = dif::PresentationFrame {
        facts: Some(dif::PictureFacts {
            flags: dif::FACT_SURVEILLANCE,
            newest_track_ns: time_ns,
            frozen_limit_ns: 5_000_000_000,
            ..dif::PictureFacts::default()
        }),
        tracks,
        ..dif::PresentationFrame::default()
    };
    frame.header.engine_time_ns = time_ns;
    for &key_a in alerted {
        for (net, _) in TAGS {
            frame.alerts.push(dif::AlertRecord {
                net,
                key_a,
                mark_a: key_a,
                flags: dif::FLAG_REQUIRED,
                ..dif::AlertRecord::default()
            });
        }
    }
    frame
}

/// Draws `frame` and gives what the report says of each alert, with the rows of alert tags the
/// picture has: one for each block that shows them, blanks in the off half of the flash.
fn drawn(display: &mut Display, frame: &dif::PresentationFrame) -> (Vec<(u8, u8)>, usize) {
    display.draw(frame).unwrap();
    let mut report = dif::PresentationReport::default();
    let id = ReportId {
        frame_digest: [7; 32],
        position: 1,
        display_seq: 1,
        visible_ns: 0,
    };
    display.report(frame, &id, &mut report);
    let list = display.scope_list();
    let tags = TAGS.map(|(_, tag)| tag).join(" ");
    let blank = " ".repeat(tags.len());
    let rows = (0..list.texts.x.len())
        .filter(|&row| list.texts.layer[row] == LAYER_BLOCK)
        .filter(|&row| {
            let start = list.texts.start[row] as usize;
            let text = &list.text[start..start + list.texts.len[row] as usize];
            text == tags || text == blank
        })
        .count();
    let items = report.items.iter().map(|i| (i.outcome, i.reason)).collect();
    (items, rows)
}

// Derivation: symbols lie 11 px apart over the whole picture, so none of the 40 places of a block is
// free and no form of it is drawn. Then its tags are not on the scope, and none of its three alerts
// may be reported presented: a full block, an altitude alone, and a symbol with a doubt tag. The same
// aircraft with the scope to itself has its tags, and they are.
// REQ: OA-DIF-015
#[test]
fn an_alert_whose_block_found_no_place_is_not_reported_presented() {
    let mut display = display();
    for (detail, flags) in [
        (dif::DETAIL_FULL, 0),
        (dif::DETAIL_ALTITUDE_ONLY, 0),
        (dif::DETAIL_SYMBOL_ONLY, dif::DOUBT_LOW_QUALITY as u16),
    ] {
        let mut victim = aircraft(9, middle(), detail, flags);
        if let (dif::DETAIL_FULL, Some(scope)) = (detail, victim.scope.as_mut()) {
            scope.held = dif::HELD_CALLSIGN;
            scope.flight_callsign = *b"UAL1\0\0\0\0";
        }
        for flash_out in [false, true] {
            let case = format!("detail {detail}, off half {flash_out}");
            let mut tracks = crowd();
            tracks.push(victim);
            let (said, rows) = drawn(&mut display, &frame(tracks, &[9], flash_out));
            assert_eq!(rows, 0, "{case}: the block has a place");
            assert_eq!(said, [NOT_DRAWN; 3], "{case}: no tag is drawn");
            let alone = frame(vec![victim], &[9], flash_out);
            assert_eq!(drawn(&mut display, &alone), (vec![YES; 3], 1), "{case}");
        }
    }
}

// Derivation: a symbol-only aircraft with no doubt tag, and a suspended block, have no block, but the
// traffic build draws the tags of their alerts beside the symbol and nothing takes them away. They are
// on the scope, alone or in a crowd, so the alerts are presented.
// REQ: OA-DIF-015
#[test]
fn the_tags_beside_a_symbol_with_no_block_are_reported_presented() {
    let mut display = display();
    let symbol = aircraft(9, middle(), dif::DETAIL_SYMBOL_ONLY, 0);
    let mut suspended = aircraft(9, middle(), dif::DETAIL_ALTITUDE_ONLY, 0);
    suspended.doubt = dif::DOUBT_BLOCK_SUSPENDED;
    for victim in [symbol, suspended] {
        for flash_out in [false, true] {
            for mut tracks in [Vec::new(), crowd()] {
                let case = format!("{} others, off half {flash_out}", tracks.len());
                tracks.push(victim);
                let (said, rows) = drawn(&mut display, &frame(tracks, &[9], flash_out));
                assert_eq!(rows, 1, "{case}: the tags are not in the picture");
                assert_eq!(said, [YES; 3], "{case}");
            }
        }
    }
}

// Derivation: 1 has its block; 2 is a symbol with no block, whose tags are drawn; 3 is in the frame and
// off the map; 4 is not in the frame. Each is answered for itself, whatever stands before it.
// REQ: OA-DIF-015
#[test]
fn each_alert_is_answered_for_its_own_aircraft() {
    let mut display = display();
    let (x, y) = middle();
    let mut away = aircraft(3, (x, y), dif::DETAIL_ALTITUDE_ONLY, 0);
    away.lat_e7 += 100_000_000;
    let tracks = vec![
        aircraft(1, (x - 300, y), dif::DETAIL_ALTITUDE_ONLY, 0),
        aircraft(2, (x + 300, y), dif::DETAIL_SYMBOL_ONLY, 0),
        away,
    ];
    let four = frame(tracks.clone(), &[4, 3, 2, 1], false);
    let (said, rows) = drawn(&mut display, &four);
    assert_eq!(rows, 2);
    assert_eq!(said[..6], [OFF_AREA; 6]);
    assert_eq!(said[6..], [YES; 6]);
    // An alert that marks 1 while no tag was drawn for it: the block of 1 is there and says nothing of
    // an alert, so it does not present one.
    let mut other = frame(tracks, &[4], false);
    for alert in &mut other.alerts {
        alert.mark_a = 1;
    }
    assert_eq!(drawn(&mut display, &other), (vec![NOT_DRAWN; 3], 0));
}
