//! Controller-facing ownership state: typed inputs, legible state distinctions, and fixed caps.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::{list_new, DisplayError, DisplayList, ALIGN_RIGHT};
use oa_display::ownership::{
    build_ownership_line, build_ownership_status, ownership_caps, ownership_line_fits,
    ownership_status_fits, HandoffField, OwnerField, OwnershipLine, OwnershipPhase,
    OwnershipStatus, LAYER_OWNERSHIP, OWNERSHIP_ID_BYTES, OWNERSHIP_TEXT_BYTES,
};
use oa_display::palette;
use oa_display::project::{projection_new, Projection};
use oa_display::raster::{frame_digest, frame_len, rasterize, FrameSpec};
use oa_display::scene::LEGEND_STRIP_PX;

const SCREEN: FrameSpec = FrameSpec {
    width: 800,
    height: 200,
    stride: 3200,
};

fn projection(width: u32) -> Projection {
    projection_new(419_786_000, -879_048_000, 20.0, width, 200, LEGEND_STRIP_PX).unwrap()
}

fn id(s: &str) -> [u8; OWNERSHIP_ID_BYTES] {
    let mut out = [0; OWNERSHIP_ID_BYTES];
    for (to, from) in out.iter_mut().zip(s.bytes()) {
        *to = from;
    }
    out
}

fn status(phase: OwnershipPhase, owner: &str) -> OwnershipStatus {
    OwnershipStatus {
        callsign: id("DAL56"),
        current_owner: id(owner),
        phase,
    }
}

fn draw(input: &OwnershipStatus) -> (DisplayList, Vec<u8>) {
    let mut list = list_new(ownership_caps()).unwrap();
    build_ownership_status(&mut list, &projection(SCREEN.width), input).unwrap();
    let mut pixels = vec![0; frame_len(&SCREEN)];
    rasterize(&list, &SCREEN, &mut pixels).unwrap();
    (list, pixels)
}

fn text(list: &DisplayList) -> &str {
    let start = usize::try_from(list.texts.start[0]).unwrap();
    let len = usize::try_from(list.texts.len[0]).unwrap();
    list.text.get(start..start + len).unwrap()
}

#[test]
fn owner_offer_acceptance_and_stale_delivery_have_distinct_pixel_evidence() {
    let views = [
        (
            status(OwnershipPhase::Current, "ZAU12"),
            "FLIGHT DAL56 OWNER ZAU12 | CURRENT",
            palette::TARGET,
        ),
        (
            status(OwnershipPhase::Offered { to: id("ZMP34") }, "ZAU12"),
            "FLIGHT DAL56 OWNER ZAU12 | OFFERED TO ZMP34",
            palette::HANDOFF_OFFERED,
        ),
        (
            status(OwnershipPhase::Accepted { by: id("ZMP34") }, "ZAU12"),
            "FLIGHT DAL56 OWNER ZAU12 | ACCEPTED BY ZMP34",
            palette::HANDOFF_ACCEPTED,
        ),
        (
            status(OwnershipPhase::StaleOffer { to: id("ZAU12") }, "ZMP34"),
            "FLIGHT DAL56 OWNER ZMP34 | STALE OFFER TO ZAU12",
            palette::ALERT,
        ),
    ];
    let mut digests = Vec::new();
    for (input, expected_text, expected_colour) in views {
        let (list, pixels) = draw(&input);
        assert_eq!(text(&list), expected_text);
        assert_eq!(list.texts.colour, [expected_colour]);
        assert_eq!(list.texts.layer, [LAYER_OWNERSHIP]);
        assert_eq!(list.texts.align, [ALIGN_RIGHT]);
        assert_eq!(list.texts.y, [(SCREEN.height as i32 - 42) * 16]);
        assert!(list.rects.x0.is_empty());
        assert_eq!(list.texts.x.len(), 1);
        assert!(list.texts.len[0] as usize <= OWNERSHIP_TEXT_BYTES);
        digests.push(frame_digest(&SCREEN, &pixels).unwrap());
    }
    for i in 0..digests.len() {
        for j in i + 1..digests.len() {
            assert_ne!(
                digests[i], digests[j],
                "each ownership state changes pixels"
            );
        }
    }
}

#[test]
fn accepted_phase_keeps_the_existing_owner_visible() {
    let (list, _) = draw(&status(
        OwnershipPhase::Accepted { by: id("ZMP34") },
        "ZAU12",
    ));
    assert_eq!(text(&list), "FLIGHT DAL56 OWNER ZAU12 | ACCEPTED BY ZMP34");
}

#[test]
fn the_one_row_budget_covers_the_maximum_ids_and_refuses_bad_input_atomically() {
    let caps = ownership_caps();
    assert_eq!(
        (
            caps.lines,
            caps.rects,
            caps.circles,
            caps.polylines,
            caps.poly_vertices
        ),
        (0, 0, 0, 0, 0)
    );
    assert_eq!((caps.texts, caps.text_bytes), (1, OWNERSHIP_TEXT_BYTES));

    let maximum = OwnershipStatus {
        callsign: [b'Z'; OWNERSHIP_ID_BYTES],
        current_owner: [b'Z'; OWNERSHIP_ID_BYTES],
        phase: OwnershipPhase::StaleOffer {
            to: [b'Z'; OWNERSHIP_ID_BYTES],
        },
    };
    let (list, _) = draw(&maximum);
    assert!(text(&list).len() <= OWNERSHIP_TEXT_BYTES);

    let mut invalid = status(OwnershipPhase::Current, "ZAU12");
    invalid.current_owner = *b"Zau12\0\0\0";
    let mut list = list_new(caps).unwrap();
    let before = list.clone();
    assert!(build_ownership_status(&mut list, &projection(SCREEN.width), &invalid).is_err());
    assert_eq!(
        list, before,
        "invalid identifiers do not leave partial evidence"
    );

    let too_narrow = status(OwnershipPhase::StaleOffer { to: id("ZAU12") }, "ZMP34");
    assert!(build_ownership_status(&mut list, &projection(320), &too_narrow).is_err());
    assert_eq!(list, before, "a clipped line is refused before drawing");
}

fn drawn(line: &OwnershipLine) -> (String, u8) {
    let mut list = list_new(ownership_caps()).unwrap();
    build_ownership_line(&mut list, &projection(SCREEN.width), line).unwrap();
    (text(&list).to_owned(), list.texts.colour[0])
}

fn flight(owner: OwnerField, handoff: HandoffField) -> OwnershipLine {
    OwnershipLine::Flight {
        callsign: id("ABC101"),
        owner,
        handoff,
    }
}

#[test]
fn doubt_absence_and_a_flight_not_in_view_are_marked_in_the_alert_colour() {
    let current = HandoffField::Phase(OwnershipPhase::Current);
    let one = id("SECTOR1");
    for (line, expected, colour) in [
        (
            flight(OwnerField::Stated(one), current),
            "FLIGHT ABC101 OWNER SECTOR1 | CURRENT",
            palette::TARGET,
        ),
        (
            flight(OwnerField::Doubtful(Some(one)), current),
            "FLIGHT ABC101 OWNER SECTOR1? | CURRENT",
            palette::ALERT,
        ),
        (
            flight(OwnerField::Doubtful(None), current),
            "FLIGHT ABC101 OWNER ? | CURRENT",
            palette::ALERT,
        ),
        (
            flight(OwnerField::Unstated, current),
            "FLIGHT ABC101 OWNER NONE",
            palette::ALERT,
        ),
        (
            flight(OwnerField::Stated(one), HandoffField::Doubtful),
            "FLIGHT ABC101 OWNER SECTOR1 | HANDOFF ?",
            palette::ALERT,
        ),
        (
            flight(OwnerField::Doubtful(Some(one)), HandoffField::Doubtful),
            "FLIGHT ABC101 OWNER SECTOR1? | HANDOFF ?",
            palette::ALERT,
        ),
        (
            flight(
                OwnerField::Doubtful(None),
                HandoffField::Phase(OwnershipPhase::Offered { to: id("SECTOR2") }),
            ),
            "FLIGHT ABC101 OWNER ? | OFFERED TO SECTOR2",
            palette::ALERT,
        ),
        (
            OwnershipLine::NotInView {
                callsign: id("ABC101"),
            },
            "FLIGHT ABC101 NOT IN VIEW",
            palette::ALERT,
        ),
    ] {
        assert_eq!(drawn(&line), (expected.to_owned(), colour), "{expected}");
    }
}

#[test]
fn a_status_and_its_line_form_draw_the_same_and_unusable_ids_are_refused() {
    let status = status(OwnershipPhase::Accepted { by: id("ZMP34") }, "ZAU12");
    let (a, _) = draw(&status);
    assert_eq!(drawn(&OwnershipLine::from(status)).0, text(&a));
    let proj = projection(SCREEN.width);
    let mut list = list_new(ownership_caps()).unwrap();
    for bad in [
        flight(OwnerField::Stated(id("sector1")), HandoffField::Doubtful),
        flight(
            OwnerField::Unstated,
            HandoffField::Phase(OwnershipPhase::Offered { to: [0; 8] }),
        ),
        OwnershipLine::NotInView { callsign: [0; 8] },
    ] {
        assert!(ownership_line_fits(&proj, &bad).is_err());
        assert!(build_ownership_line(&mut list, &proj, &bad).is_err());
    }
    assert!(list.texts.x.is_empty());
    // Room: a frame too short or too narrow reports no fit rather than failing.
    let line = flight(OwnerField::Unstated, HandoffField::Doubtful);
    for (height, fits) in [(153, false), (154, true)] {
        let proj = projection_new(
            419_786_000,
            -879_048_000,
            20.0,
            800,
            height,
            LEGEND_STRIP_PX,
        )
        .unwrap();
        assert_eq!(
            ownership_line_fits(&proj, &line),
            Ok(fits),
            "height {height}"
        );
    }
    let narrow =
        projection_new(419_786_000, -879_048_000, 20.0, 100, 200, LEGEND_STRIP_PX).unwrap();
    assert_eq!(ownership_line_fits(&narrow, &line), Ok(false));
    assert_eq!(ownership_line_fits(&proj, &line), Ok(true));
}

fn at_width(width: u32) -> Projection {
    projection_new(419_786_000, -879_048_000, 20.0, width, 200, LEGEND_STRIP_PX).unwrap()
}

#[test]
fn the_line_fits_exactly_when_it_clears_the_eight_pixel_right_margin() {
    let status = status(OwnershipPhase::Current, "ZAU12");
    let line = OwnershipLine::from(status);
    let text = "FLIGHT DAL56 OWNER ZAU12 | CURRENT";
    // Independent of the code under test: the glyph grid width at size 10, in sixteenths.
    let width16 = i64::from(oa_display::font::text_width_units(text.len())) * 10 * 16
        / i64::from(oa_display::font::CAP_HEIGHT);
    let narrowest = u32::try_from((width16 + 8 * 16 + 15) / 16).unwrap();
    for (width, fits) in [
        (narrowest - 1, false),
        (narrowest, true),
        (narrowest + 1, true),
    ] {
        let proj = at_width(width);
        assert_eq!(ownership_line_fits(&proj, &line), Ok(fits), "width {width}");
        assert_eq!(
            ownership_status_fits(&proj, &status),
            Ok(fits),
            "width {width}"
        );
        let mut list = list_new(ownership_caps()).unwrap();
        assert_eq!(
            build_ownership_line(&mut list, &proj, &line).is_ok(),
            fits,
            "width {width}"
        );
        if fits {
            // Right aligned, 8 px in from the right edge.
            assert_eq!(list.texts.x[0], i32::try_from(width - 8).unwrap() * 16);
        }
    }
    // The status form refuses what cannot be drawn and reports a frame with no room.
    let bad = OwnershipStatus {
        callsign: [0; 8],
        ..status
    };
    assert!(ownership_status_fits(&at_width(800), &bad).is_err());
    let short = projection_new(419_786_000, -879_048_000, 20.0, 800, 153, LEGEND_STRIP_PX).unwrap();
    assert_eq!(ownership_status_fits(&short, &status), Ok(false));
}

// ---- The ownership line takes its size from TextSizes --------------------------------------------

// REQ: OA-DSP-122
#[test]
fn the_line_at_a_given_size_fits_exactly_when_it_clears_the_margin_at_that_size() {
    use oa_display::ownership::{build_ownership_line_with, ownership_line_fits_with};
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    let status = status(OwnershipPhase::Current, "ZAU12");
    let line = OwnershipLine::from(status);
    let text = "FLIGHT DAL56 OWNER ZAU12 | CURRENT";
    for size in [10u8, 17] {
        let sizes = TextSizes {
            ownership: size,
            ..TEXT_SIZES_TODAY
        };
        let width16 =
            i64::from(oa_display::font::text_width_units(text.len())) * i64::from(size) * 16
                / i64::from(oa_display::font::CAP_HEIGHT);
        let narrowest = u32::try_from((width16 + 8 * 16 + 15) / 16).unwrap();
        for (width, fits) in [(narrowest - 1, false), (narrowest, true)] {
            let proj = at_width(width);
            assert_eq!(
                ownership_line_fits_with(&proj, &line, &sizes),
                Ok(fits),
                "{size} {width}"
            );
            let mut list = list_new(ownership_caps()).unwrap();
            assert_eq!(
                build_ownership_line_with(&mut list, &proj, &line, &sizes).is_ok(),
                fits,
                "{size} {width}"
            );
            if fits {
                assert_eq!(list.texts.size, [size]);
            }
        }
    }
    // Today's sizes are the no-argument form.
    let proj = at_width(400);
    let (mut a, mut b) = (
        list_new(ownership_caps()).unwrap(),
        list_new(ownership_caps()).unwrap(),
    );
    build_ownership_line(&mut a, &proj, &line).unwrap();
    build_ownership_line_with(&mut b, &proj, &line, &TEXT_SIZES_TODAY).unwrap();
    assert_eq!(a.texts.size, b.texts.size);
    assert_eq!(a.texts.x, b.texts.x);
    assert_eq!(a.texts.y, b.texts.y);
}

// REQ: OA-DSP-122
#[test]
fn the_status_forms_with_a_size_equal_the_line_forms_with_it() {
    use oa_display::ownership::{build_ownership_status_with, ownership_status_fits_with};
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    let status = status(OwnershipPhase::Current, "ZAU12");
    let line = OwnershipLine::from(status);
    for size in [10u8, 17] {
        let sizes = TextSizes {
            ownership: size,
            ..TEXT_SIZES_TODAY
        };
        for width in [200u32, 400, 600] {
            let proj = at_width(width);
            assert_eq!(
                ownership_status_fits_with(&proj, &status, &sizes),
                oa_display::ownership::ownership_line_fits_with(&proj, &line, &sizes)
            );
        }
        let proj = at_width(600);
        let (mut a, mut b) = (
            list_new(ownership_caps()).unwrap(),
            list_new(ownership_caps()).unwrap(),
        );
        build_ownership_status_with(&mut a, &proj, &status, &sizes).unwrap();
        oa_display::ownership::build_ownership_line_with(&mut b, &proj, &line, &sizes).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.texts.size, [size]);
    }
}

// REQ: OA-DSP-122
#[test]
fn a_frame_one_pixel_too_short_for_the_row_is_refused_by_name() {
    let line = OwnershipLine::from(status(OwnershipPhase::Current, "ZAU12"));
    // Where the row stands above the bottom edge, read from a frame that has room.
    let build = |height: u32| {
        let proj = projection_new(
            419_786_000,
            -879_048_000,
            20.0,
            600,
            height,
            LEGEND_STRIP_PX,
        )
        .unwrap();
        let mut l = list_new(ownership_caps()).unwrap();
        build_ownership_line(&mut l, &proj, &line).map(|()| l.texts.y[0])
    };
    let from_bottom = 400 - build(400).unwrap() / 16;
    let least = LEGEND_STRIP_PX + 8 + u32::try_from(from_bottom).unwrap();
    assert!(build(least).is_ok());
    assert_eq!(
        build(least - 1),
        Err(DisplayError::BadView(
            "frame leaves no room for ownership status row"
        ))
    );
}

// Derivation: an identifier is capital letters and digits, then zeros; a letter after the first
// zero ends the identifier badly, so it is refused as a lowercase letter is.
// REQ: OA-DSP-122
#[test]
fn an_identifier_with_a_byte_after_its_terminator_is_refused() {
    let proj = projection(SCREEN.width);
    let mut list = list_new(ownership_caps()).unwrap();
    let before = list.clone();
    let mut gapped = status(OwnershipPhase::Current, "ZAU12");
    gapped.current_owner = *b"ZA\0U12\0\0";
    assert!(build_ownership_status(&mut list, &proj, &gapped).is_err());
    assert!(ownership_status_fits(&proj, &gapped).is_err());
    assert_eq!(list, before);
}
