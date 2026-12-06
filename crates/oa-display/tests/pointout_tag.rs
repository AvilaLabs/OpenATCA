//! The `PO` tag of a block with a point-out pending: where it is drawn, in what colour, and that
//! a frame with no point-out is the frame it was.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::interaction::{entry_preview, Intent, PreviewInput, Prior};
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{projection_new, Projection};
use oa_display::text::text_str;
use oa_display::traffic::*;

const PLAIN: TrafficStyle = TrafficStyle {
    unknown_mark: false,
    ..DEFAULT_STYLE
};
const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn target(addr: u32, name: &str, flags: u16, offset: i32) -> Target {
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
        flags,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

fn rows(l: &DisplayList) -> Vec<(String, u8)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (l.text[s..s + n].to_string(), l.texts.colour[i])
        })
        .collect()
}

fn draw(ts: &[Target], marks: &BlockMarks<'_>) -> Result<(DisplayList, BlockSpans), DisplayError> {
    let mut set = targets_new(ts.len()).unwrap();
    for t in ts {
        targets_push(&mut set, t).unwrap();
    }
    let mut spans = block_spans_new(ts.len());
    let mut l = list_new(traffic_caps(ts.len(), &PLAIN).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        marks,
    )?;
    Ok((l, spans))
}

fn two(flags: u16) -> [Target; 2] {
    [target(1, "AAL1", flags, 0), target(2, "UAL2", 0, 100_000)]
}

// REQ: OA-DSP-141
#[test]
fn a_pending_point_out_adds_one_po_row_after_the_altitude_and_nothing_else() {
    let ts = two(0);
    let (base, _) = draw(&ts, &BlockMarks::default()).unwrap();
    let pending = [BlockPointOut { address: 1 }];
    let (now, spans) = draw(
        &ts,
        &BlockMarks {
            pointouts: &pending,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let (base, now) = (rows(&base), rows(&now));
    assert_eq!(now.len(), base.len() + 1);
    let (first, count) = block_span(&spans, 0).unwrap();
    // Callsign, altitude, then the tag row, then what followed.
    assert_eq!(now[first].0, "AAL1");
    assert_eq!(now[first + 2], ("PO".to_string(), pal::TARGET));
    let without: Vec<_> = now
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != first + 2)
        .map(|(_, r)| r.clone())
        .collect();
    assert_eq!(without, base);
    assert_eq!(now.iter().filter(|r| r.0 == "PO").count(), 1);
    assert!(count >= 4);
    assert!(is_tag_line("PO"));
    assert!(is_tag_line("CST PO"));
    assert!(!is_tag_line("PO PO2"));
}

// REQ: OA-DSP-141
#[test]
fn the_tag_joins_the_state_tags_in_one_row_and_follows_the_block_colour() {
    let ts = two(T_COAST);
    let pending = [BlockPointOut { address: 1 }];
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
    let (l, _) = draw(
        &ts,
        &BlockMarks {
            pointouts: &pending,
            ownership: &owned,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let r = rows(&l);
    let tag = r.iter().find(|r| r.0.contains("PO")).unwrap();
    assert_eq!(tag, &("CST PO".to_string(), pal::TEXT));
    // A block of another position's flight is the limited block and still carries the tag.
    let pending = [BlockPointOut { address: 2 }];
    let (l, _) = draw(
        &ts,
        &BlockMarks {
            pointouts: &pending,
            ownership: &owned,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let r = rows(&l);
    assert!(r.contains(&("PO".to_string(), pal::TARGET)));
    assert_eq!(r.iter().filter(|r| r.0.contains("PO")).count(), 1);
}

// REQ: OA-DSP-141
#[test]
fn no_mark_no_change_and_an_unsorted_list_is_refused() {
    let ts = two(0);
    let plain = draw(&ts, &BlockMarks::default()).unwrap().0;
    let empty: [BlockPointOut; 0] = [];
    let marked = draw(
        &ts,
        &BlockMarks {
            pointouts: &empty,
            ..BlockMarks::default()
        },
    )
    .unwrap()
    .0;
    assert_eq!(rows(&plain), rows(&marked));
    // A mark for an aircraft that is not drawn is ignored.
    let absent = [BlockPointOut { address: 99 }];
    let ignored = draw(
        &ts,
        &BlockMarks {
            pointouts: &absent,
            ..BlockMarks::default()
        },
    )
    .unwrap()
    .0;
    assert_eq!(rows(&plain), rows(&ignored));
    for bad in [
        [BlockPointOut { address: 2 }, BlockPointOut { address: 1 }],
        [BlockPointOut { address: 1 }, BlockPointOut { address: 1 }],
    ] {
        let err = draw(
            &ts,
            &BlockMarks {
                pointouts: &bad,
                ..BlockMarks::default()
            },
        )
        .err()
        .unwrap();
        assert_eq!(
            err,
            DisplayError::BadView("point-out marks are not strictly address-sorted")
        );
    }
}

// REQ: OA-UI-028
#[test]
fn each_point_out_entry_previews_what_it_will_do() {
    let preview = |intent| {
        let line = entry_preview(
            &PreviewInput {
                callsign: "AAL123",
                prior: Prior::None,
                unit_name: "SECTOR2",
            },
            intent,
        );
        text_str(&line).to_owned()
    };
    assert_eq!(preview(Intent::RequestPointOut(2)), "AAL123 PO -> SECTOR2");
    assert_eq!(
        preview(Intent::ApprovePointOut(2)),
        "AAL123 PO APPROVE FROM SECTOR2"
    );
    assert_eq!(
        preview(Intent::RefusePointOut(2)),
        "AAL123 PO REFUSE FROM SECTOR2"
    );
    assert_eq!(
        preview(Intent::CancelPointOut(2)),
        "AAL123 PO CANCEL -> SECTOR2"
    );
}
