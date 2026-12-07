//! The R-side demonstration frame: the refusals of `build_r_side` at their exact boundaries, the
//! banner and the entry-receipt line it appends, and the overlay capacity it asks for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::interaction::interaction_new;
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{projection_new, Projection};
use oa_display::traffic::{targets_new, TargetSet, DEFAULT_STYLE};
use oa_display::workstation::*;
use oa_workstation::{
    position_new, EntryFidelity, EntryOutcome, EntryReceipt, EvidenceConfidence, Position, D_SIDE,
    R_SIDE,
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn projection(height: u32) -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, height, 0).unwrap()
}

fn position(role: u8) -> Position {
    position_new(*b"ZAU-RA\0\0", role, 60).unwrap()
}

fn receipt(outcome: EntryOutcome) -> EntryReceipt {
    EntryReceipt {
        kind: None,
        outcome,
        fidelity: EntryFidelity {
            task_row_id: None,
            task_confidence: EvidenceConfidence::OpenAtcaOnly,
            context_row_id: None,
            context_confidence: EvidenceConfidence::OpenAtcaOnly,
            syntax_is_openatca_difference: true,
            response_row_id: None,
            response_confidence: EvidenceConfidence::OpenAtcaOnly,
            response_is_openatca_difference: true,
        },
        doubt: None,
    }
}

fn list() -> DisplayList {
    let overlay = ListCaps {
        lines: 64,
        rects: 16,
        circles: 16,
        polylines: 16,
        poly_vertices: 256,
        texts: 64,
        text_bytes: 4096,
    };
    list_new(overlay).unwrap()
}

fn build(
    p: &Projection,
    pos: &Position,
    receipt: Option<&EntryReceipt>,
    list: &mut DisplayList,
) -> Result<RSideFrameReport, DisplayError> {
    let set: TargetSet = targets_new(1).unwrap();
    let interaction = interaction_new();
    build_r_side(
        list,
        &RSideFrame {
            projection: p,
            ellipsoid: &oa_geo::wgs84(),
            position: pos,
            targets: &set,
            traffic_style: &DEFAULT_STYLE,
            interaction: &interaction,
            entry_receipt: receipt,
        },
    )
}

fn texts_of(l: &DisplayList) -> Vec<(String, (i32, i32), u8, u8)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.text[s..s + n].to_string(),
                (l.texts.x[i], l.texts.y[i]),
                l.texts.colour[i],
                l.texts.layer[i],
            )
        })
        .collect()
}

// Derivation: the demonstration is the R-side screen, so the D side (role 1) is refused with that
// reason and nothing is appended to the list.
// REQ: OA-DSP-143
#[test]
fn a_position_that_is_not_the_r_side_is_refused() {
    let mut l = list();
    let refused = build(&projection(600), &position(D_SIDE), None, &mut l);
    assert_eq!(
        refused,
        Err(DisplayError::BadView(
            "R-side demonstration requires an R-side position"
        ))
    );
    assert!(l.rects.x0.is_empty() && l.texts.x.is_empty());
}

// Derivation: the banner is 24 pixels and needs 16 more below it, so 40 pixels is the least height;
// 39 is refused and 40 is drawn.
// REQ: OA-DSP-143
#[test]
fn the_banner_needs_forty_pixels_of_height_exactly() {
    let mut l = list();
    let refused = build(&projection(39), &position(R_SIDE), None, &mut l);
    assert_eq!(
        refused,
        Err(DisplayError::BadView(
            "R-side prototype banner needs at least 40 pixels of height"
        ))
    );
    assert!(l.rects.x0.is_empty());
    let mut l = list();
    assert!(build(&projection(40), &position(R_SIDE), None, &mut l).is_ok());
    assert_eq!(l.rects.x0.len(), 1);
}

// Derivation: the banner is `width * 16` sixteenths of a pixel wide in an i32, so the widest is
// i32::MAX / 16 = 134217727 pixels (2147483632 sixteenths); one more overflows and is refused.
// REQ: OA-DSP-143
#[test]
fn a_banner_width_that_overflows_sixteenths_is_refused_at_the_boundary() {
    let mut wide = projection(600);
    wide.width = 134_217_727;
    let mut l = list();
    assert!(build(&wide, &position(R_SIDE), None, &mut l).is_ok());
    assert_eq!(l.rects.x1[0], 2_147_483_632);
    wide.width = 134_217_728;
    let mut l = list();
    assert_eq!(
        build(&wide, &position(R_SIDE), None, &mut l),
        Err(DisplayError::BadView("R-side banner width overflows"))
    );
}

// Derivation: with no receipt the frame adds one rectangle, from (0, 0) to (width * 16, 24 * 16) =
// (12800, 384) in the background colour on layer 12, and the banner text at (8 * 16, 5 * 16) =
// (128, 80), size 12, dim text colour, layer 13; the report says 20 traces, the rows of the
// differences list.
// REQ: OA-DSP-143
#[test]
fn the_banner_is_one_rectangle_and_one_line_of_text_at_exact_places() {
    let mut l = list();
    let report = build(&projection(600), &position(R_SIDE), None, &mut l).unwrap();
    assert_eq!(report.trace_count, 20);
    assert_eq!(R_SIDE_TRACES.len(), 20);
    assert_eq!(
        (l.rects.x0[0], l.rects.y0[0], l.rects.x1[0], l.rects.y1[0]),
        (0, 0, 12_800, 384)
    );
    assert_eq!((l.rects.colour[0], l.rects.layer[0]), (pal::BACKGROUND, 12));
    let banner = texts_of(&l)
        .into_iter()
        .filter(|t| t.0.starts_with("OPENATCA R-SIDE"))
        .collect::<Vec<_>>();
    assert_eq!(
        banner,
        [(
            "OPENATCA R-SIDE PROTOTYPE - NOT ERAM".to_owned(),
            (128, 80),
            pal::DIM_TEXT,
            13
        )]
    );
    assert!(texts_of(&l)
        .iter()
        .all(|t| !t.0.starts_with("OPENATCA ENTRY")));
    assert_eq!(
        l.texts.size[texts_of(&l)
            .iter()
            .position(|t| t.0 == banner[0].0)
            .unwrap()],
        12
    );
}

// Derivation: each outcome has its own words and colour, at (8 * 16, 27 * 16) = (128, 432), size 11,
// layer 13: applied in the text colour, unchanged in the dim colour, refused in the alert colour.
// REQ: OA-DSP-143
#[test]
fn an_entry_receipt_adds_its_outcome_line_in_its_own_colour() {
    for (outcome, text, colour) in [
        (EntryOutcome::Applied, "OPENATCA ENTRY APPLIED", pal::TEXT),
        (
            EntryOutcome::Unchanged,
            "OPENATCA ENTRY UNCHANGED",
            pal::DIM_TEXT,
        ),
        (EntryOutcome::Refused, "OPENATCA ENTRY REFUSED", pal::ALERT),
    ] {
        let mut l = list();
        let receipt = receipt(outcome);
        build(&projection(600), &position(R_SIDE), Some(&receipt), &mut l).unwrap();
        let found = texts_of(&l)
            .into_iter()
            .filter(|t| t.0.starts_with("OPENATCA ENTRY"))
            .collect::<Vec<_>>();
        assert_eq!(found, [(text.to_owned(), (128, 432), colour, 13)]);
        let at = texts_of(&l).iter().position(|t| t.0 == text).unwrap();
        assert_eq!(l.texts.size[at], 11);
    }
}

// Derivation: the overlay asks for exactly one rectangle and two texts of 48 + 32 = 80 bytes, and a
// list with one text too few is refused by the push of the receipt line with the list's own error.
// REQ: OA-DSP-143
#[test]
fn the_overlay_capacity_is_exact_and_a_list_without_it_is_refused() {
    let caps = r_side_overlay_caps();
    assert_eq!(
        (
            caps.lines,
            caps.rects,
            caps.circles,
            caps.polylines,
            caps.poly_vertices
        ),
        (0, 1, 0, 0, 0)
    );
    assert_eq!((caps.texts, caps.text_bytes), (2, 80));
    // An empty target set draws nothing, so the overlay's own capacity is all the frame needs.
    let receipt = receipt(EntryOutcome::Applied);
    let run = |caps: ListCaps, receipt: Option<&EntryReceipt>| {
        let mut l = list_new(caps).unwrap();
        build(&projection(600), &position(R_SIDE), receipt, &mut l).map(|_| ())
    };
    assert!(run(caps, Some(&receipt)).is_ok());
    assert!(run(ListCaps { texts: 1, ..caps }, Some(&receipt)).is_err());
    assert!(run(ListCaps { rects: 0, ..caps }, None).is_err());
    assert!(run(
        ListCaps {
            text_bytes: 35,
            ..caps
        },
        None
    )
    .is_err());
    assert!(run(
        ListCaps {
            text_bytes: 36,
            ..caps
        },
        None
    )
    .is_ok());
}
