//! The R-side demonstration frame: the refusals of `build_r_side` at their exact boundaries, the
//! banner and the entry-receipt line it appends, and the overlay capacity it asks for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::core::workstation::*;
use oa_display::eram::Look;
use oa_display::interaction::{
    interaction_new, select_target, InteractionResult, InteractionState,
};
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{projection_new, Projection};
use oa_display::traffic::{targets_new, TargetSet, TrafficStyle, DEFAULT_STYLE};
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
    let look = (Look::Product, 100, &interaction_new());
    build_as(p, pos, receipt, list, look)
}

fn build_as(
    p: &Projection,
    pos: &Position,
    receipt: Option<&EntryReceipt>,
    list: &mut DisplayList,
    (look, text_percent, interaction): (Look, u16, &InteractionState),
) -> Result<RSideFrameReport, DisplayError> {
    let set: TargetSet = targets_new(1).unwrap();
    build_r_side(
        list,
        &RSideFrame {
            projection: p,
            ellipsoid: &oa_geo::wgs84(),
            position: pos,
            targets: &set,
            traffic_style: &DEFAULT_STYLE,
            interaction,
            entry_receipt: receipt,
            ownership: &[],
            alerts: &[],
            look,
            destinations: &[],
            text_percent,
            status_percent: 100,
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
        (
            EntryOutcome::Refused,
            "OPENATCA ENTRY REFUSED - SEE CONSOLE",
            pal::ALERT,
        ),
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

fn aircraft(addr: u32, name: &str, offset: i32) -> oa_display::traffic::Target {
    use oa_display::traffic::*;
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

// Derivation: two targets, one given an owner and one not owned: the frame counts one owned, one not
// owned and none of unknown ownership; with no ownership list both are of unknown ownership and the
// list drawn is the list `build_traffic` draws, so a frame with no handoff is the frame it was.
// REQ: OA-DEMO-009
#[test]
fn the_frame_takes_the_owner_of_each_track_and_an_empty_list_changes_nothing() {
    use oa_display::traffic::{build_traffic, targets_push, BlockOwnership, Ownership};
    let mut set: TargetSet = targets_new(2).unwrap();
    targets_push(&mut set, &aircraft(1, "AAL1", 0)).unwrap();
    targets_push(&mut set, &aircraft(2, "UAL2", 100_000)).unwrap();
    let caps = ListCaps {
        lines: 64,
        circles: 64,
        texts: 256,
        text_bytes: 8192,
        rects: 64,
        polylines: 0,
        poly_vertices: 0,
    };
    let proj = projection(600);
    let pos = position(R_SIDE);
    let interaction = interaction_new();
    let frame = |ownership: &'static [BlockOwnership]| {
        let mut l = list_new(caps).unwrap();
        let report = build_r_side(
            &mut l,
            &RSideFrame {
                projection: &proj,
                ellipsoid: &oa_geo::wgs84(),
                position: &pos,
                targets: &set,
                traffic_style: &DEFAULT_STYLE,
                interaction: &interaction,
                entry_receipt: None,
                ownership,
                alerts: &[],
                look: oa_display::eram::Look::Product,
                destinations: &[],
                text_percent: 100,
                status_percent: 100,
            },
        )
        .unwrap();
        (l, report.traffic)
    };
    static OWNED: [BlockOwnership; 2] = [
        BlockOwnership {
            address: 1,
            owner: Ownership::Owned,
        },
        BlockOwnership {
            address: 2,
            owner: Ownership::NotOwned,
        },
    ];
    let (_, stats) = frame(&OWNED);
    assert_eq!(
        (
            stats.owned_tracks,
            stats.not_owned_tracks,
            stats.ownership_unknown_tracks
        ),
        (1, 1, 0)
    );
    let (none, stats) = frame(&[]);
    assert_eq!(
        (
            stats.owned_tracks,
            stats.not_owned_tracks,
            stats.ownership_unknown_tracks
        ),
        (0, 0, 2)
    );
    let mut plain = list_new(caps).unwrap();
    build_traffic(&mut plain, &proj, &oa_geo::wgs84(), &set, &DEFAULT_STYLE).unwrap();
    // The traffic of the two frames is the same drawing, every field of every primitive: the frame
    // adds only its banner, one rectangle and one text, after the traffic.
    assert_eq!(none.lines, plain.lines);
    assert_eq!(none.circles, plain.circles);
    assert_eq!(none.polylines, plain.polylines);
    assert_eq!(none.poly_x, plain.poly_x);
    assert_eq!(none.poly_y, plain.poly_y);
    assert_eq!(none.caps, plain.caps);
    let n = plain.rects.x0.len();
    assert_eq!(none.rects.x0.len(), n + 1);
    assert_eq!(none.rects.x0[..n], plain.rects.x0[..]);
    assert_eq!(none.rects.y0[..n], plain.rects.y0[..]);
    assert_eq!(none.rects.x1[..n], plain.rects.x1[..]);
    assert_eq!(none.rects.y1[..n], plain.rects.y1[..]);
    assert_eq!(none.rects.colour[..n], plain.rects.colour[..]);
    assert_eq!(none.rects.layer[..n], plain.rects.layer[..]);
    let n = plain.texts.x.len();
    assert_eq!(none.texts.x.len(), n + 1);
    assert_eq!(none.texts.x[..n], plain.texts.x[..]);
    assert_eq!(none.texts.y[..n], plain.texts.y[..]);
    assert_eq!(none.texts.size[..n], plain.texts.size[..]);
    assert_eq!(none.texts.align[..n], plain.texts.align[..]);
    assert_eq!(none.texts.start[..n], plain.texts.start[..]);
    assert_eq!(none.texts.len[..n], plain.texts.len[..]);
    assert_eq!(none.texts.colour[..n], plain.texts.colour[..]);
    assert_eq!(none.texts.layer[..n], plain.texts.layer[..]);
    assert!(none.text.starts_with(plain.text.as_str()));
    assert_eq!(
        none.text.len(),
        plain.text.len() + texts_of(&none)[n].0.len()
    );
    assert!(!none.faulted && !plain.faulted);
}

// In the ERAM look the prototype mark is one small dim line in the corner, with no band over the map (OA-DSP-154).
// REQ: OA-DSP-154
#[test]
fn the_eram_look_draws_the_prototype_mark_small_at_the_corner_with_no_band() {
    let mut l = list();
    let set: TargetSet = targets_new(1).unwrap();
    let interaction = interaction_new();
    let p = projection(600);
    let pos = position(R_SIDE);
    build_r_side(
        &mut l,
        &RSideFrame {
            projection: &p,
            ellipsoid: &oa_geo::wgs84(),
            position: &pos,
            targets: &set,
            traffic_style: &DEFAULT_STYLE,
            interaction: &interaction,
            entry_receipt: None,
            ownership: &[],
            alerts: &[],
            look: oa_display::eram::Look::Eram,
            destinations: &[],
            text_percent: 100,
            status_percent: 100,
        },
    )
    .unwrap();
    assert!(l.rects.x0.is_empty());
    let mark: Vec<_> = texts_of(&l)
        .into_iter()
        .filter(|t| t.0.starts_with("OPENATCA R-SIDE"))
        .collect();
    assert_eq!(mark.len(), 1);
    assert_eq!(mark[0].1, (128, 64));
    assert_eq!(mark[0].2, pal::DIM_TEXT);
    assert_eq!(l.texts.size[0], 10);
}

// Derivation: the traffic is built first, so a style it refuses (a block of no pixels) is refused
// by `build_r_side` before any banner is added.
// REQ: OA-DSP-112
#[test]
fn a_traffic_style_the_builder_refuses_is_refused_before_the_banner_is_added() {
    let mut l = list();
    let set: TargetSet = targets_new(1).unwrap();
    let interaction = interaction_new();
    let style = TrafficStyle {
        block_px: 0,
        ..DEFAULT_STYLE
    };
    let frame = RSideFrame {
        projection: &projection(600),
        ellipsoid: &oa_geo::wgs84(),
        position: &position(R_SIDE),
        targets: &set,
        traffic_style: &style,
        interaction: &interaction,
        entry_receipt: None,
        ownership: &[],
        alerts: &[],
        look: oa_display::eram::Look::Product,
        destinations: &[],
        text_percent: 100,
        status_percent: 100,
    };
    assert!(build_r_side(&mut l, &frame).is_err());
    assert!(l.rects.x0.is_empty());
}

// Derivation: a text scale whose notice size is over the 255 pixels a size can say is refused by its
// name. The ERAM look has no band and its mark needs a text row: a list without one refuses it. A
// refused selection adds its status row, which the overlay holds beside the mark and not beside the
// mark and a receipt.
// Break: draw at the largest size a byte holds; drop the error of the mark's or the status' push.
// REQ: OA-DSP-143
#[test]
fn a_text_scale_past_a_byte_and_a_list_without_room_for_a_row_are_refused() {
    let (p, r_side) = (projection(600), position(R_SIDE));
    let mut state = interaction_new();
    let past = (Look::Product, u16::MAX, &state);
    assert_eq!(
        build_as(&p, &r_side, None, &mut list(), past),
        Err(DisplayError::BadView("R-side text scale is out of range"))
    );
    let overlay = r_side_overlay_caps();
    for (texts, drawn) in [(0, false), (1, true)] {
        let mut l = list_new(ListCaps { texts, ..overlay }).unwrap();
        let built = build_as(&p, &r_side, None, &mut l, (Look::Eram, 100, &state));
        assert_eq!((built.is_ok(), l.rects.x0.len()), (drawn, 0));
    }
    let selected = select_target(&mut state, &[], 1, 0, 0, None);
    assert!(matches!(selected, InteractionResult::Refused(_)));
    let receipt = receipt(EntryOutcome::Applied);
    for (receipt, drawn) in [(None, true), (Some(&receipt), false)] {
        let mut l = list_new(overlay).unwrap();
        let built = build_as(&p, &r_side, receipt, &mut l, (Look::Product, 100, &state));
        assert_eq!(built.is_ok(), drawn);
    }
}
