//! The `CA STARTING` line and the `CA` tag drawn through `build_traffic_alerted`: what they draw,
//! where, and in what colour.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{projection_new, Projection};
use oa_display::safety::{build_ca_starting, CA_STATUS_SIZE, LAYER_BANNER};
use oa_display::traffic::*;

const PLAIN: TrafficStyle = TrafficStyle {
    unknown_mark: false,
    ..DEFAULT_STYLE
};
const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn rows(l: &DisplayList) -> Vec<(String, u8)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (l.text[s..s + n].to_string(), l.texts.colour[i])
        })
        .collect()
}

fn target(addr: u32, name: &str, offset: i32) -> Target {
    let mut callsign = [0u8; 8];
    for (d, b) in callsign.iter_mut().zip(name.bytes()) {
        *d = b;
    }
    Target {
        lat_e7: ORD.0 + offset,
        lon_e7: ORD.1 + offset,
        track_ddeg: NO_U16,
        gs_dkt: NO_U16,
        alt_ft: 35_000,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign,
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

fn alerted(marks: &[BlockAlertMark]) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(2).unwrap();
    targets_push(&mut set, &target(1, "AAL1", 0)).unwrap();
    targets_push(&mut set, &target(2, "UAL2", 100_000)).unwrap();
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    let stats =
        build_traffic_alerted(&mut l, &proj(), &oa_geo::wgs84(), &set, &PLAIN, &[], marks).unwrap();
    (l, stats)
}

// REQ: OA-DSP-027
#[test]
fn ca_starting_is_drawn_once_in_the_normal_colour_where_it_is_asked() {
    let mut l = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 4,
        text_bytes: 64,
    })
    .unwrap();
    build_ca_starting(&mut l, (128, 800), ALIGN_LEFT).unwrap();
    assert_eq!(rows(&l), [("CA STARTING".to_string(), pal::TEXT)]);
    assert_eq!((l.texts.x[0], l.texts.y[0]), (128, 800));
    assert_eq!(l.texts.align, [ALIGN_LEFT]);
    assert_eq!(l.texts.size, [CA_STATUS_SIZE]);
    assert_eq!(l.texts.layer, [LAYER_BANNER]);
    assert_ne!(pal::TEXT, pal::ALERT);
}

// REQ: OA-DSP-027
#[test]
fn an_alert_mark_draws_the_ca_tag_in_the_alert_colour_on_that_block_only() {
    let mark = [BlockAlertMark {
        address: 1,
        conflict: AlertState::Unacknowledged,
        terrain: AlertState::None,
        altitude: AlertState::None,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let (marked, stats) = alerted(&mark);
    let tags: Vec<_> = rows(&marked)
        .into_iter()
        .enumerate()
        .filter(|(_, r)| r.0 == "CA")
        .collect();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].1 .1, pal::ALERT);
    assert_eq!(stats.alert_tags, 1);
    // The tag is the row above the first row of the marked aircraft's block.
    let i = tags[0].0;
    assert_eq!(rows(&marked)[i + 1].0, "AAL1");
    // With the mark removed there is no tag, and the frame is the unmarked frame.
    let (plain, stats) = alerted(&[]);
    assert_eq!(stats.alert_tags, 0);
    assert!(rows(&plain).iter().all(|r| r.0 != "CA"));
    assert_eq!(rows(&plain).len() + 1, rows(&marked).len());
}

// REQ: OA-DSP-027
#[test]
fn build_traffic_owned_takes_the_owner_of_each_block_and_an_empty_list_changes_nothing() {
    let draw = |ownership: &[BlockOwnership]| {
        let mut set = targets_new(2).unwrap();
        targets_push(&mut set, &target(1, "AAL1", 0)).unwrap();
        targets_push(&mut set, &target(2, "UAL2", 100_000)).unwrap();
        let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
        build_traffic_owned(&mut l, &proj(), &oa_geo::wgs84(), &set, &PLAIN, ownership).unwrap();
        rows(&l)
    };
    let owned = [
        BlockOwnership {
            address: 1,
            owner: Ownership::Owned,
        },
        BlockOwnership {
            address: 2,
            owner: Ownership::NotOwned,
        },
    ];
    assert_ne!(draw(&owned), draw(&[]));
    assert_eq!(draw(&[]), draw(&[]));
}

// Derivation: the tag of a graded conflict alert is `CA`, `CA`, `CA!`, `CA!!` (w2-72). Every
// character of every text a frame with an open alert of each grade draws must have a glyph, or it
// draws as the crossed box; the check reads the strokes the raster would draw, as OA-DSP-145 does.
// REQ: OA-DSP-145
#[test]
fn no_text_of_a_frame_with_an_open_ca_alert_draws_a_character_the_font_lacks() {
    use oa_display::font::{strokes_of, MISSING};
    for grade in 0..=3u8 {
        let mark = [BlockAlertMark {
            address: 1,
            conflict: AlertState::Unacknowledged,
            terrain: AlertState::Acknowledged,
            altitude: AlertState::Acknowledged,
            route: AlertState::Acknowledged,
            sua: AlertState::None,
            conflict_grade: grade,
        }];
        let (list, _) = alerted(&mark);
        let all = rows(&list);
        assert!(all.iter().any(|r| r.0.starts_with("CA")), "grade {grade}");
        for (text, _) in all {
            for ch in text.chars().filter(|c| *c != ' ') {
                assert_ne!(
                    strokes_of(ch),
                    MISSING,
                    "grade {grade}: no glyph for {ch:?} in {text:?}"
                );
            }
        }
    }
}
