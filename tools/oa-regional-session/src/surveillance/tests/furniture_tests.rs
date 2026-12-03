//! The coast list and the status area stand below the alert lists' reserved areas, clear of every
//! other text, and a frame that cannot hold them refuses the session by name. Checked by the
//! geometry of the drawn rows, not by a digest.
use super::*;
use oa_display::core::coast_list::{build_coast_list_at, CoastEntry};
use oa_display::core::font::text_block_bounds_px;
use oa_display::core::list::{list_new, push_text, ListCaps, ALIGN_RIGHT};
use oa_display::core::status_area::{
    build_status_area_at, StatusAreaInputs, SurveillanceState, STATUS_ROWS,
};

const WIDTHS: [(u32, u32); 3] = [(778, 600), (1600, 1200), (1920, 1080)];

fn furniture_profile(width: u32, height: u32) -> SurveillanceProfile {
    SurveillanceProfile {
        frame_width: width,
        frame_height: height,
        furniture: true,
        ..DEFAULT_SURVEILLANCE_PROFILE
    }
}

fn session_at(width: u32, height: u32) -> Result<Surveillance, String> {
    surveillance_new_with_profile(
        test_model(),
        test_config(100.0),
        furniture_profile(width, height),
    )
}

type Rect = (i32, i32, i32, i32);

/// The padded bounds of every text row of `list` as the rendered rows carry them.
fn bounds_of(list: &DisplayList) -> Vec<Rect> {
    (0..list.texts.x.len())
        .map(|row| {
            let b = text_row_bounds(list, row).expect("row bounds");
            (b.x0, b.y0, b.x1, b.y1)
        })
        .collect()
}

fn disjoint(a: Rect, b: Rect) -> bool {
    a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1
}

/// Draws every list at its largest on the scope of `s`: the CA list with its doubt note and
/// `pairs` pairs, the MSAW list with `alerts` alerts, the longest coast list and status area, the
/// lost-surveillance notice and the stamp line. Returns the list and the row ranges of each.
struct Drawn {
    list: DisplayList,
    ca: (usize, usize),
    la: (usize, usize),
    coast: (usize, usize),
    status: (usize, usize),
}

fn draw_all(s: &Surveillance, pairs: usize, alerts: usize) -> Drawn {
    let proj = &s.scope.view.proj;
    let mut list = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 80,
        text_bytes: 4096,
    })
    .expect("list");
    let (_, alert, _) = pair_session();
    let names = CaNames::new();
    let ca_pairs = vec![(alert, CaPairState::NoPosition); pairs];
    let a0 = list.texts.x.len();
    render_ca_list(&mut list, proj, &ca_pairs, &names, 3).expect("CA list");
    let a1 = list.texts.x.len();
    let entries: Vec<MsawListEntry> = (0..alerts)
        .map(|i| {
            entry(
                0x100 + i as u32,
                MarkerState::Warning,
                true,
                MsawPlace::NoPosition,
            )
        })
        .collect();
    render_msaw_list(&mut list, proj, &entries, &names).expect("MSAW list");
    let a2 = list.texts.x.len();
    let layout = furniture_layout(proj.top_inset);
    let coast: Vec<CoastEntry> = (0..20)
        .map(|i| CoastEntry {
            callsign: *b"ABCDEFGH",
            addr: 0xA000 + i,
            callsign_conflict: false,
            age_s: Some(i),
        })
        .collect();
    build_coast_list_at(&mut list, &coast, 99_000, layout.coast_top_px).expect("coast");
    let a3 = list.texts.x.len();
    let inputs = StatusAreaInputs {
        utc_seconds_of_day: Some(86_399),
        range_nm: 999,
        altimeter_hundredths: Some(3_099),
        filter_low_hundreds: Some(999),
        filter_high_hundreds: Some(999),
        surveillance: SurveillanceState::Failed,
        unowned_tracks: 99_999,
    };
    build_status_area_at(&mut list, proj, &inputs, layout.status_top_px).expect("status");
    let a4 = list.texts.x.len();
    oa_display::core::safety::build_surveillance_lost(&mut list, proj).expect("notice");
    let stamp_y =
        (i32::try_from(proj.height).unwrap() - oa_scope_replay::frame::STAMP_FROM_BOTTOM_PX) * 16;
    let stamp_x = (i32::try_from(proj.width).unwrap() - 8) * 16;
    push_text(
        &mut list,
        (stamp_x, stamp_y),
        12,
        ALIGN_RIGHT,
        oa_display::palette::TEXT,
        oa_display::core::traffic::LAYER_BLOCK,
        "REGIONAL RESEARCH  CURRENT POSITIONS 99999 / DRAWN 99999",
    )
    .expect("stamp");
    Drawn {
        list,
        ca: (a0, a1),
        la: (a1, a2),
        coast: (a2, a3),
        status: (a3, a4),
    }
}

// Derivation: at each width with the CA list at its 8 rows, heading and doubt note (10 rows), the
// MSAW list at 8 rows and heading (9), the coast list at heading, 8 rows and `+n MORE` (10), the
// status area at 6 rows, the lost-surveillance notice and the stamp, no two rows overlap except
// two rows of one furniture list, one 14 px pitch apart in their 16 px boxes; every alert row is
// inside the frame whole; and the coast list stands below the MSAW list's last possible row and
// the status area below the CA list's.
// Mutation killed: stand the furniture at the top of the scope again, or on the alert lists'
// current rows, or under the stamp.
// REQ: OA-DSP-108, OA-DSP-109
#[test]
fn the_furniture_stands_clear_of_every_other_row_with_every_list_full() {
    for (width, height) in WIDTHS {
        let s = session_at(width, height).expect("a frame that holds the furniture");
        let d = draw_all(&s, 12, 12);
        let rows = bounds_of(&d.list);
        let in_list = |row: usize, r: (usize, usize)| row >= r.0 && row < r.1;
        assert_eq!(d.ca.1 - d.ca.0, 10, "CA list: heading, doubt note, 8 rows");
        assert_eq!(d.la.1 - d.la.0, 9, "MSAW list: heading, 8 rows");
        assert_eq!(d.coast.1 - d.coast.0, 10, "coast: heading, 8 rows, +n MORE");
        assert_eq!(d.status.1 - d.status.0, STATUS_ROWS);
        let (w, h) = (
            i32::try_from(width).unwrap(),
            i32::try_from(height).unwrap(),
        );
        for row in (d.ca.0..d.la.1).chain(d.coast.0..d.status.1) {
            let r = rows[row];
            assert!(
                r.0 >= 0 && r.1 >= 0 && r.2 <= w && r.3 <= h,
                "{width}: row {row} {:?} is not whole in the frame",
                text_at(&d.list, row)
            );
        }
        for i in 0..rows.len() {
            for j in i + 1..rows.len() {
                let same_list = [d.coast, d.status]
                    .iter()
                    .any(|&r| in_list(i, r) && in_list(j, r));
                // The lost-surveillance notice over the alert lists is a finding of its own, not
                // of the furniture: it is checked against the furniture and the stamp only.
                let notice_over_alerts = (i == d.status.1 || j == d.status.1)
                    && (in_list(i, (d.ca.0, d.la.1)) || in_list(j, (d.ca.0, d.la.1)));
                assert!(
                    same_list || notice_over_alerts || disjoint(rows[i], rows[j]),
                    "{width}x{height}: {:?} {:?} overlaps {:?} {:?}",
                    text_at(&d.list, i),
                    rows[i],
                    text_at(&d.list, j),
                    rows[j]
                );
            }
        }
        let lowest = |r: (usize, usize)| rows[r.0..r.1].iter().map(|b| b.3).max().unwrap();
        let highest = |r: (usize, usize)| rows[r.0..r.1].iter().map(|b| b.1).min().unwrap();
        assert!(
            highest(d.coast) >= lowest(d.la),
            "coast list is below the MSAW list"
        );
        assert!(
            highest(d.status) >= lowest(d.ca),
            "status area is below the CA list"
        );
    }
}

// Derivation: the alert lists are drawn from the top of the scope whatever they hold, and the
// furniture stands where the lists' maximum rows put it, so with no alert, one and a full list the
// furniture rows are at the same positions and the alert rows' first rows do not move.
// REQ: OA-DSP-108, OA-DSP-109
#[test]
fn the_furniture_does_not_move_when_an_alert_appears() {
    let s = session_at(778, 600).expect("session");
    let positions = |d: &Drawn| -> Vec<(i32, i32)> {
        (d.coast.0..d.status.1)
            .map(|row| (d.list.texts.x[row], d.list.texts.y[row]))
            .collect()
    };
    let none = draw_all(&s, 0, 0);
    let one = draw_all(&s, 1, 1);
    let full = draw_all(&s, 12, 12);
    assert_eq!(positions(&none), positions(&one));
    assert_eq!(positions(&one), positions(&full));
    let first_rows = |d: &Drawn| (d.list.texts.y[d.ca.0], d.list.texts.y[d.la.0]);
    assert_eq!(first_rows(&one), first_rows(&full));
}

/// The least width at which the padded boxes of the widest coast row and status row, and the
/// notice centred on `width`, are disjoint, found from the rendered bounds and no formula of the
/// layout.
fn geometric_width_ok(width: u32) -> bool {
    let w16 = i32::try_from(width).unwrap() * 16;
    let coast = text_block_bounds_px(
        (8 * 16, 0),
        10,
        oa_display::core::list::ALIGN_LEFT,
        14,
        1,
        12,
    );
    let status = text_block_bounds_px((w16 - 8 * 16, 0), 10, ALIGN_RIGHT, 14, 1, 12);
    let notice = text_block_bounds_px((w16 / 2 / 16 * 16, 0), 24, 1, 17, 1, 26);
    let r = |b: oa_display::core::font::TextBounds| (b.x0, 0, b.x1, 1);
    disjoint(r(coast), r(notice)) && disjoint(r(status), r(notice)) && disjoint(r(coast), r(status))
}

// Derivation: the least width is found from the padded bounds of the widest rows (14 characters at
// size 10) and of the 17-character notice at size 24 centred on the frame: the notice spans
// floor(w/2) - 202 to floor(w/2) + 210 (its padded bounds start 2 px before its centred text and
// run 17 advances of 24 px past that start), the coast list ends at 8 + 140 + 2 = 150 and the
// status area starts at w - 146, so w is least at 713.
// The least height is the lowest row end plus the stamp's 22 px and its 2 px of padding.
// REQ: OA-DSP-108, OA-DSP-109
#[test]
fn a_frame_one_pixel_under_the_limit_is_refused_by_name_and_the_limit_itself_starts() {
    let top = regional_status_plan().expect("plan").top_inset_px();
    let layout = furniture_layout(top);
    let least_width = (0..2_000u32)
        .find(|&w| geometric_width_ok(w))
        .expect("a width");
    assert_eq!(least_width, 713);
    assert_eq!(furniture_min_width_px(layout), 713);
    // Rows end at the coast list's last: top inset + 8 + 144 (MSAW list) + 4 + 10 * 14.
    let least_height = top + 8 + 144 + 4 + 140 + 22 + 2;
    assert_eq!(least_height, 600);
    assert_eq!(furniture_min_height_px(layout), 600);
    // Each list's own end. Coast list: top inset + 8 + 144 + 4 + 10 rows of 14. Status area: top
    // inset + 8 + 160 (heading, doubt note and 8 rows of 16) + 4 + 6 rows of 14.
    let top = i32::try_from(top).expect("top");
    assert_eq!(layout.coast_bottom_px, top + 8 + 144 + 4 + 140);
    assert_eq!(layout.status_bottom_px, top + 8 + 160 + 4 + 84);
    // Width: one under refuses, naming the notice, the pixels needed and given; the limit starts.
    // The strip itself needs 778 px, so a session is refused for width before the furniture can
    // be; the check of the furniture's own width is made on the check itself.
    let refusal = furniture_fits(layout, 1, 712, 600).expect_err("712 px wide is refused");
    assert!(refusal.contains("frame width"), "{refusal}");
    assert!(refusal.contains("need 713 px"), "{refusal}");
    assert!(refusal.contains("frame gives 712 px"), "{refusal}");
    assert_eq!(furniture_fits(layout, 1, 713, 600), Ok(()));
    assert!(
        session_at(777, 600).is_err(),
        "the strip's own width floor holds"
    );
    // Height.
    let refusal = session_at(778, 599).err().expect("599 px high is refused");
    assert!(refusal.contains("frame height"), "{refusal}");
    assert!(refusal.contains("need 600 px"), "{refusal}");
    assert!(refusal.contains("frame gives 599 px"), "{refusal}");
    assert!(session_at(778, 600).is_ok());
    assert!(furniture_fits(layout, 1, 778, 599).is_err());
    assert_eq!(furniture_fits(layout, 1, 778, 600), Ok(()));
    // The track limit itself fits; one over and two over do not.
    let most = oa_display::core::status_area::STATUS_AREA_MAX_TRACKS;
    assert_eq!(furniture_fits(layout, most, 778, 600), Ok(()));
    for over in [1, 2] {
        let refusal = furniture_fits(layout, most + over, 778, 600).expect_err("over the limit");
        assert!(
            refusal.contains(&format!("do not fit {} tracks", most + over)),
            "{refusal}"
        );
    }
    // Without the furniture the same frames start: nothing is refused for what is not drawn.
    let plain = |w, h| {
        surveillance_new_with_profile(
            test_model(),
            test_config(100.0),
            SurveillanceProfile {
                frame_width: w,
                frame_height: h,
                ..DEFAULT_SURVEILLANCE_PROFILE
            },
        )
        .is_ok()
    };
    assert!(plain(778, 599));
    // Tracks past what the rows' widths were sized for are refused too.
    let many = surveillance_new_with_profile(
        test_model(),
        test_config(100.0),
        SurveillanceProfile {
            max_tracks: 100_000,
            ..furniture_profile(1920, 1080)
        },
    );
    assert!(many.is_err());
}

// Derivation: both aircraft of a conflict stand where the coast list's rows are drawn (a point 60
// px from the left edge, 40 px below the list's first row, 778 px wide). Their blocks cannot stand
// on the list, so the pass moves them clear of its rows; the alert tag `CA` is still shown on the
// frame it flashes on (two tags counted and two `CA` rows drawn), and no drawn row overlaps the
// tags, whatever else moved.
// Mutation killed: leave the furniture out of the placer's obstacles, or drop a tag whose block
// had to move.
// REQ: OA-DSP-101, OA-DSP-108
#[test]
fn an_alert_tag_over_the_furniture_is_still_shown_and_clear_of_it() {
    let mut s = session_at(778, 600).expect("session");
    let proj = s.scope.view.proj;
    let layout = furniture_layout(proj.top_inset);
    let (lat, lon) =
        oa_display::core::project::unproject(&proj, 60 * 16, (layout.coast_top_px + 40) * 16)
            .expect("a point on the scope");
    let frame_at = |s: &mut Surveillance, time: i64| {
        surveillance_begin(s, time).expect("begin");
        for address in [0x123456, 0x123457] {
            let mut event = position(time, time, address, u64::try_from(time).unwrap());
            if let EventKind::Position {
                latitude_e7,
                longitude_e7,
                ..
            } = &mut event.kind
            {
                *latitude_e7 = lat;
                *longitude_e7 = lon;
            }
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(s, &event).expect("admitted");
        }
        surveillance_finish(s, None).expect("frame")
    };
    frame_at(&mut s, SECOND_NS);
    let on = frame_at(&mut s, 2 * SECOND_NS);
    assert_eq!(on.ca_open.len(), 1, "the pair is in conflict");
    assert_eq!(on.traffic_stats.map(|t| t.alert_tags), Some(2));
    let rows = surveillance_text_rows(&s).expect("rows");
    // The tags are on the block layer; the pair's own label `CA` on the connector is not.
    let tags: Vec<&SurveillanceTextRow> = rows
        .iter()
        .filter(|r| r.text == "CA" && s.scope.list.texts.layer[r.row] == LAYER_BLOCK)
        .collect();
    assert_eq!(tags.len(), 2, "both tags are shown");
    let (first, end) = s.scope.furniture_rows;
    assert!(end > first, "the furniture is drawn");
    for tag in tags {
        for furniture in rows.iter().filter(|r| r.row >= first && r.row < end) {
            let (a, b) = (tag.bounds, furniture.bounds);
            assert!(
                a.x1 <= b.x0 || b.x1 <= a.x0 || a.y1 <= b.y0 || b.y1 <= a.y0,
                "tag {a:?} overlaps {:?} {b:?}",
                furniture.text
            );
        }
    }
}

// Derivation: the live console's profile draws the furniture and starts on its own 800 by 600
// frame, which holds it with no pixel to spare in height (the rows end 24 px short of the foot,
// the stamp's padded top); no other profile draws it.
// REQ: OA-DSP-108, OA-DSP-109
#[test]
fn only_the_operator_profile_draws_the_furniture_and_its_frame_holds_it() {
    use crate::runtime::{
        RegionalRunProfile, DEFAULT_REGIONAL_RUN_PROFILE, OPERATOR_REGIONAL_RUN_PROFILE,
    };
    let operator = OPERATOR_REGIONAL_RUN_PROFILE.surveillance;
    assert!(operator.furniture);
    for other in [
        DEFAULT_REGIONAL_RUN_PROFILE,
        RegionalRunProfile::recorded_peak(),
        RegionalRunProfile::recorded_peak_rendered(),
        RegionalRunProfile::recorded_hour_rendered(),
        RegionalRunProfile::scale_tracks(),
        RegionalRunProfile::scale_tracks_rendered(),
        RegionalRunProfile::flight_plan_capacity(),
    ] {
        assert!(!other.surveillance.furniture);
    }
    let s = surveillance_new_with_profile(test_model(), test_config(100.0), operator)
        .expect("the operator frame holds the furniture");
    assert!(s.scope.furniture);
    let layout = furniture_layout(s.scope.view.proj.top_inset);
    assert_eq!(
        furniture_min_height_px(layout),
        i32::try_from(operator.frame_height).unwrap()
    );
}
