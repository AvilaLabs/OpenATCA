use super::*;

// oa-display raster pixels are XRGB8888; FrameSpec.stride supplies the native byte pitch.
const XRGB8888_BYTES_PER_PIXEL: usize = 4;

pub(super) fn assert_all_text_disjoint(runtime: &RegionalRuntime) {
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime text rows are valid");
    for (left_index, left) in rows.iter().enumerate() {
        for right in rows.iter().skip(left_index + 1) {
            // Consecutive rows of one block are `BLOCK_PITCH` (14 px) apart, one text line (12 px,
            // the size plus 2) plus a 2 px gap; their bounds add 2 px of clearance on every side,
            // so they meet in that margin by 2 px. No glyph pixel is shared.
            // `ISR` written after a block's tags is one of that block's stack, though it does not
            // start where the rows above and below do; its writer keeps it clear of all others
            // (OA-DSP-181).
            let stacked =
                (left.bounds.x0 == right.bounds.x0 || left.text == "ISR" || right.text == "ISR")
                    && (left.bounds.y0 - right.bounds.y0).abs() == 14;
            // The rows of the coast list and of the status area are 14 px apart in 16 px boxes.
            let furniture = surveillance::same_furniture_pitch(&runtime.surveillance, left, right);
            let disjoint = stacked
                || furniture
                || left.bounds.x1 <= right.bounds.x0
                || right.bounds.x1 <= left.bounds.x0
                || left.bounds.y1 <= right.bounds.y0
                || right.bounds.y1 <= left.bounds.y0;
            assert!(
                disjoint,
                "overlapping rendered rows: {:?} {:?} and {:?} {:?}",
                left.text, left.bounds, right.text, right.bounds
            );
        }
    }
}

pub(super) fn assert_notice_isolated(
    runtime: &RegionalRuntime,
    expected: &str,
    row_kind: oa_display::status_strip::StatusStripRow,
) {
    let spec = regional_frame_spec(runtime).expect("completed frame geometry is available");
    let actual = regional_pixels(runtime).expect("completed frame pixels are available");
    assert_notice_isolated_with_frame(&runtime.surveillance, expected, row_kind, &spec, actual);
}

pub(super) fn assert_safety_text_pixels(session: &surveillance::Surveillance, expected: &str) {
    let row = surveillance::surveillance_text_rows(session)
        .expect("actual safety text rows are valid")
        .into_iter()
        .find(|row| row.text == expected)
        .expect("expected safety state is present in the actual display list");
    let spec = surveillance::surveillance_frame_spec(session).unwrap();
    let pixels = surveillance::surveillance_pixels(session).unwrap();
    let placement = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .row(oa_display::status_strip::StatusStripRow::Safety(0))
        .unwrap();
    assert_eq!(placement.size(), 10);
    let planned = placement.bounds_for(expected).unwrap();
    assert_eq!(
        (row.bounds.x0, row.bounds.x1, row.bounds.y0),
        (planned.x0, planned.x1, planned.y0)
    );
    assert!(
        row.bounds.y1 <= planned.y1,
        "actual ink remains within the reserved row"
    );
    assert!(row.bounds.x0 >= 0 && row.bounds.y0 >= 0);
    assert!(row.bounds.x1 <= spec.width as i32 && row.bounds.y1 <= spec.height as i32);
    let mut reference = oa_display::list::list_new(oa_display::list::ListCaps {
        lines: 1,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: expected.len(),
    })
    .unwrap();
    // The banner's right border is based on glyph width, which is slightly inside the
    // conservative padded character-cell box. Reproduce that deliberate border too.
    let glyph_width = i32::try_from(
        i64::from(oa_display::core::font::text_width_units(expected.len())) * 10
            / i64::from(oa_display::core::font::CAP_HEIGHT),
    )
    .unwrap();
    let border_x = placement.x_px() + glyph_width + 2;
    oa_display::list::push_line(
        &mut reference,
        (border_x * 16, row.bounds.y0 * 16),
        (border_x * 16, row.bounds.y1 * 16),
        oa_display::palette::ALERT,
        placement.layer(),
    )
    .unwrap();
    oa_display::list::push_text(
        &mut reference,
        (placement.x_px() * 16, placement.y_px() * 16),
        10,
        oa_display::core::list::ALIGN_LEFT,
        oa_display::palette::ALERT,
        placement.layer(),
        expected,
    )
    .unwrap();
    let mut isolated = vec![0; oa_display::raster::frame_len(&spec)];
    oa_display::raster::rasterize(&reference, &spec, &mut isolated).unwrap();
    // The renderer's padded box includes the safety backdrop's red border. Compare the
    // complete ink rectangle, excluding its two-pixel padding, so that border cannot pass
    // this oracle when the warning glyphs are missing or clipped. The known right-border
    // column is also excluded from the nonblank glyph count below.
    let x0 = usize::try_from(row.bounds.x0 + 2).unwrap();
    let x1 = usize::try_from(row.bounds.x1 - 2).unwrap();
    let y0 = usize::try_from(row.bounds.y0 + 2).unwrap();
    let y1 = usize::try_from(row.bounds.y1 - 2).unwrap();
    assert!(x0 < x1 && y0 < y1);
    let stride = usize::try_from(spec.stride).unwrap();
    let alert = oa_display::palette::bytes_of(oa_display::palette::ALERT).unwrap();
    let mut ink_pixels = 0usize;
    for y in y0..y1 {
        let start = y
            .checked_mul(stride)
            .and_then(|n| n.checked_add(x0.checked_mul(XRGB8888_BYTES_PER_PIXEL)?))
            .unwrap();
        let end = y
            .checked_mul(stride)
            .and_then(|n| n.checked_add(x1.checked_mul(XRGB8888_BYTES_PER_PIXEL)?))
            .unwrap();
        let actual = pixels.get(start..end).unwrap();
        let wanted = isolated.get(start..end).unwrap();
        assert_eq!(actual, wanted, "safety warning ink differs at row {y}");
        ink_pixels += wanted
            .chunks_exact(XRGB8888_BYTES_PER_PIXEL)
            .enumerate()
            .filter(|(offset, pixel)| {
                x0 + offset != usize::try_from(border_x).unwrap() && *pixel == alert.as_slice()
            })
            .count();
    }
    assert!(
        ink_pixels > 0,
        "the independent literal has visible warning ink"
    );
}

fn assert_notice_isolated_with_frame(
    session: &surveillance::Surveillance,
    expected: &str,
    row_kind: oa_display::status_strip::StatusStripRow,
    spec: &oa_display::raster::FrameSpec,
    actual: &[u8],
) {
    assert!(!expected.is_empty(), "expected status text is nonempty");
    let rows =
        surveillance::surveillance_text_rows(session).expect("actual runtime text rows are valid");
    assert_eq!(
        rows.iter().filter(|row| row.text == expected).count(),
        1,
        "expected notice occurs once: {expected:?}"
    );

    let plan =
        oa_display::status_strip::regional_status_plan().expect("shared status layout is valid");
    let placement = plan.row(row_kind).expect("requested status row exists");
    let reserved = placement.reserved_bounds();
    let actual_text = placement
        .bounds_for(expected)
        .expect("expected notice fits the reserved row");
    let width = i32::try_from(spec.width).expect("frame width is representable");
    let height = i32::try_from(spec.height).expect("frame height is representable");
    let x0 = reserved.x0;
    let x1 = actual_text.x1;
    assert!(
        x0 >= 0 && x0 < x1 && x1 <= width && reserved.y0 >= 0 && reserved.y0 < reserved.y1,
        "crop bounds are valid: reserved={reserved:?}, text={actual_text:?}, frame={spec:?}"
    );
    assert!(
        reserved.y1 <= height,
        "reserved row is inside the frame: {reserved:?}"
    );

    let mut isolated = oa_display::list::list_new(oa_display::list::ListCaps {
        lines: if row_kind == oa_display::status_strip::StatusStripRow::Console(1) {
            1
        } else {
            0
        },
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: expected.len(),
    })
    .expect("one-text display list fits");
    if row_kind == oa_display::status_strip::StatusStripRow::Console(1) {
        let strip_bottom = i32::try_from(plan.top_inset_px())
            .expect("status strip inset is representable")
            .saturating_sub(1)
            * 16;
        oa_display::list::push_line(
            &mut isolated,
            (0, strip_bottom),
            (
                i32::try_from(spec.width).expect("frame width is representable") * 16,
                strip_bottom,
            ),
            oa_display::palette::DIM_TEXT,
            15,
        )
        .expect("shared status-strip divider fits the isolated reference");
    }
    oa_display::list::push_text(
        &mut isolated,
        (placement.x_px() * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_LEFT,
        placement.colour(),
        placement.layer(),
        expected,
    )
    .expect("expected text fits the isolated display list");
    let mut alone = vec![0; oa_display::raster::frame_len(spec)];
    oa_display::raster::rasterize(&isolated, spec, &mut alone)
        .expect("isolated expected notice rasterizes");
    let background = oa_display::palette::bytes_of(oa_display::palette::BACKGROUND)
        .expect("background palette entry exists");

    let stride = usize::try_from(spec.stride).expect("native row stride is representable");
    let x0 = usize::try_from(x0).expect("crop begins inside the frame");
    let x1 = usize::try_from(x1).expect("crop ends inside the frame");
    let y0 = usize::try_from(reserved.y0).expect("crop begins inside the frame");
    let y1 = usize::try_from(reserved.y1).expect("crop ends inside the frame");
    let mut actual_glyph_pixels = 0usize;
    let mut isolated_glyph_pixels = 0usize;
    for y in y0..y1 {
        let start = y
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(x0.checked_mul(XRGB8888_BYTES_PER_PIXEL)?))
            .expect("row crop offset is representable");
        let end = y
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(x1.checked_mul(XRGB8888_BYTES_PER_PIXEL)?))
            .expect("row crop end is representable");
        let actual_row = actual.get(start..end).expect("actual crop is in bounds");
        let isolated_row = alone.get(start..end).expect("isolated crop is in bounds");
        assert_eq!(
            actual_row, isolated_row,
            "runtime crop differs from isolated {expected:?} at y={y}"
        );
        actual_glyph_pixels += actual_row
            .chunks_exact(XRGB8888_BYTES_PER_PIXEL)
            .filter(|pixel| *pixel != background.as_slice())
            .count();
        isolated_glyph_pixels += isolated_row
            .chunks_exact(XRGB8888_BYTES_PER_PIXEL)
            .filter(|pixel| *pixel != background.as_slice())
            .count();
    }
    assert!(actual_glyph_pixels > 0, "runtime notice glyphs are visible");
    assert!(
        isolated_glyph_pixels > 0,
        "isolated notice glyphs are visible"
    );
}
