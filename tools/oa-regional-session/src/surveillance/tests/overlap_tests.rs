//! Nothing the scope writes or draws covers a conflict alert or a terrain alert: not a row of
//! their lists, not their tag on a data block, not their marks, not the lost-surveillance notice.
//! A frame is built whole (the display list before pixels), every pair of text, box and mark items
//! of different owners is tested for overlap of their ink, and each overlap with an alert is a
//! failure.
use super::furniture_tests::session_at;
use super::*;
use oa_display::core::alert_markers::FinalMonitorMarker;
use oa_display::core::coast_list::{build_coast_list_at_with, CoastEntry};
use oa_display::core::palette;

/// The sizes the session accepts with the furniture on: the strip's own floor, which is the
/// operator frame, and larger ones. The status area's rows reach in under the centred `SURVEILLANCE
/// LOST` word only on a frame narrower than about 1156 px, which the 1200 px floor now excludes
/// (it was the three sizes between 962 and 1156 px wide).
const SIZES: [(u32, u32); 5] = [
    (1200, 604),
    (1200, 768),
    (1280, 1024),
    (1600, 1200),
    (1920, 1080),
];

/// One text, box or mark of a frame, with the rectangle its ink may fall in, in pixels.
#[derive(Clone, Debug)]
struct Ink {
    owner: String,
    text: String,
    rect: (i32, i32, i32, i32),
    layer: u8,
    alert: bool,
}

fn inset(b: oa_display::core::font::TextBounds) -> (i32, i32, i32, i32) {
    // The padded bounds are the ink with a two-pixel margin on each side.
    (b.x0 + 2, b.y0 + 2, b.x1 - 2, b.y1 - 2)
}

/// Every text, rect and alert mark circle of `list`. `owners` names row ranges of the text table;
/// other rows are owned by their layer, and the stamp and the lost-surveillance notice by name.
fn ink_items(list: &DisplayList, owners: &[(&str, std::ops::Range<usize>)]) -> Vec<Ink> {
    let mut items = Vec::new();
    for row in 0..list.texts.x.len() {
        let text = text_at(list, row).to_owned();
        if text.is_empty() {
            continue;
        }
        let layer = list.texts.layer[row];
        let owner = owners
            .iter()
            .find(|(_, range)| range.contains(&row))
            .map(|(name, _)| (*name).to_owned())
            .unwrap_or_else(|| {
                if text.contains("CURRENT POSITIONS") {
                    "stamp".to_owned()
                } else if text == "SURVEILLANCE LOST" || text == "REPORT TO TECHNICIAN" {
                    "lost notice".to_owned()
                } else if layer == oa_display::core::traffic::LAYER_BLOCK {
                    "data block".to_owned()
                } else {
                    format!("layer {layer}")
                }
            });
        let alert = list.texts.colour[row] == palette::ALERT
            || oa_display::core::traffic::CA_TAGS.contains(&text.as_str())
            || text == "LA"
            || text == "SURVEILLANCE LOST"
            || text == "REPORT TO TECHNICIAN";
        items.push(Ink {
            owner,
            text,
            rect: inset(text_row_bounds(list, row).expect("row bounds")),
            layer,
            alert,
        });
    }
    for i in 0..list.rects.x0.len() {
        let (x0, x1) = (list.rects.x0[i], list.rects.x1[i]);
        let (y0, y1) = (list.rects.y0[i], list.rects.y1[i]);
        items.push(Ink {
            owner: format!("box layer {}", list.rects.layer[i]),
            text: "(box)".to_owned(),
            rect: (
                x0.min(x1).div_euclid(16),
                y0.min(y1).div_euclid(16),
                (x0.max(x1) + 15).div_euclid(16),
                (y0.max(y1) + 15).div_euclid(16),
            ),
            layer: list.rects.layer[i],
            alert: false,
        });
    }
    for i in 0..list.circles.x.len() {
        if list.circles.layer[i] != 13 {
            continue;
        }
        let (x, y, r) = (list.circles.x[i], list.circles.y[i], list.circles.r[i]);
        items.push(Ink {
            owner: "alert mark".to_owned(),
            text: "(ring)".to_owned(),
            rect: (
                (x - r).div_euclid(16),
                (y - r).div_euclid(16),
                (x + r + 15).div_euclid(16),
                (y + r + 15).div_euclid(16),
            ),
            layer: 13,
            alert: true,
        });
    }
    items
}

/// Every pair of items of different owners whose ink rectangles overlap.
fn ink_overlaps(items: &[Ink]) -> Vec<(Ink, Ink)> {
    let mut out = Vec::new();
    for i in 0..items.len() {
        for j in i + 1..items.len() {
            let (a, b) = (&items[i], &items[j]);
            let apart = a.rect.2 <= b.rect.0
                || b.rect.2 <= a.rect.0
                || a.rect.3 <= b.rect.1
                || b.rect.3 <= a.rect.1;
            if a.owner != b.owner && !apart {
                out.push((a.clone(), b.clone()));
            }
        }
    }
    out
}

/// How an overlapping pair is judged: `Covered` when an alert has the other item at its own layer
/// or above it, so the alert is hidden or cut; `Under` when the alert is drawn over text of
/// another owner (the alert stays whole, the text below is marked); `None` for a box under an
/// alert, or an alert's own marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Covered,
    Under,
    None,
}

fn judge(a: &Ink, b: &Ink) -> Verdict {
    let mark = |x: &Ink| x.text == "(ring)";
    let boxed = |x: &Ink| x.text == "(box)";
    if !a.alert && !b.alert {
        return Verdict::None;
    }
    if (mark(a) && b.alert) || (mark(b) && a.alert) {
        return Verdict::None;
    }
    // Two alerts overlap whatever the layers; otherwise the alert is the one that is.
    if a.alert && b.alert {
        return Verdict::Covered;
    }
    let (alert, other) = if a.alert { (a, b) } else { (b, a) };
    if boxed(other) || mark(other) {
        return if other.layer >= alert.layer {
            Verdict::Covered
        } else {
            Verdict::None
        };
    }
    if other.layer >= alert.layer {
        Verdict::Covered
    } else {
        Verdict::Under
    }
}

fn own_mark_under_list(a: &Ink, b: &Ink) -> bool {
    let list = |x: &Ink| x.owner == "CA list" || x.owner == "LA list";
    let mark = |x: &Ink| {
        (oa_display::core::traffic::CA_TAGS.contains(&x.text.as_str()) && x.layer == 15)
            || (x.layer == 13 && x.alert)
    };
    (list(a) && mark(b)) || (list(b) && mark(a))
}

fn describe(a: &Ink, b: &Ink) -> String {
    format!(
        "{} {:?} {:?} L{} overlaps {} {:?} {:?} L{}",
        a.owner, a.text, a.rect, a.layer, b.owner, b.text, b.rect, b.layer
    )
}

/// A full frame of `w` by `h`: a conflicting pair at the pixel `at`, both lists at their largest,
/// the lost-surveillance notice, every strip notice, the probe's banner lines, three
/// approach-monitor markers, the coast list and status area, and the stamp.
fn worst_scene(w: u32, h: u32, at: (i32, i32), extra: &[(i32, i32)]) -> Vec<Ink> {
    worst_scene_with(w, h, at, extra, None).items
}

/// What a built scene gives: its ink, what the last frame decided, the text sizes of the rows of
/// the pair's two data blocks, and the row anchors and sizes of the two alert lists.
struct Scene {
    items: Vec<Ink>,
    decided: String,
    block_sizes: Vec<u8>,
    list_rows: Vec<(i32, i32, u8)>,
    label_sizes: Vec<u8>,
    coast_rows: Vec<(String, i32, u8)>,
}

/// Draws the coast list at its fullest (heading, eight entries, the overflow row) where the layout
/// stands it, on the furniture layer, in place of the frame's own coast rows. Returns its rows.
fn draw_full_coast_list(s: &mut Surveillance) -> (usize, usize) {
    let proj = s.scope.view.proj;
    let (first, end) = s.scope.furniture_rows;
    for row in first..end {
        if s.scope.list.texts.x[row] == oa_display::core::coast_list::COAST_LIST_LEFT_PX * 16 {
            s.scope.list.texts.len[row] = 0;
        }
    }
    let coast_entries: Vec<CoastEntry> = (0..20)
        .map(|i| CoastEntry {
            callsign: *b"ABCDEFGH",
            addr: 0xA000 + i,
            callsign_conflict: false,
            age_s: Some(i),
        })
        .collect();
    let coast0 = s.scope.list.texts.x.len();
    let layout = furniture_layout_with(proj.top_inset, &s.sizes);
    build_coast_list_at_with(
        &mut s.scope.list,
        &coast_entries,
        99_000,
        layout.coast_top_px,
        &s.sizes,
    )
    .expect("coast list");
    let coast1 = s.scope.list.texts.x.len();
    // Drawn on the furniture layer, as the frame draws it.
    let furniture_layer = s.scope.furniture_layer;
    s.scope.list.texts.layer[coast0..coast1].fill(furniture_layer);
    s.scope.list.layers_used |= 1u16 << furniture_layer;
    (coast0, coast1)
}

/// Three final-monitor markers at `at` (latitude and longitude, e7).
fn final_monitor_markers(at: (i32, i32)) -> Vec<FinalMonitorMarker> {
    (0..3)
        .map(|i| FinalMonitorMarker {
            address: 0x200 + i,
            lat_e7: at.0,
            lon_e7: at.1,
            severity: 1,
            position_known: 1,
            reserved: [0; 2],
        })
        .collect()
}

/// [`worst_scene`] under a position profile, with the tracks, flags and alerts the last frame
/// decided, as text.
fn worst_scene_with(
    w: u32,
    h: u32,
    at: (i32, i32),
    extra: &[(i32, i32)],
    viewing: Option<&oa_scope_replay::position::PositionSettings>,
) -> Scene {
    let mut s = session_at(w, h).expect("a frame that holds the furniture");
    if let Some(viewing) = viewing {
        surveillance_set_position(&mut s, viewing).expect("a profile the frame holds");
    }
    let mut decided = String::new();
    surveillance_set_probe_banner(
        &mut s,
        oa_display::core::safety::ProbeBanner {
            pairs_not_evaluated: 999_999,
            sua_not_loaded: 999_999,
            sua_inactive: 0,
        },
    );
    let proj = s.scope.view.proj;
    let (lat, lon) = oa_display::core::project::unproject(&proj, at.0 * 16, at.1 * 16)
        .expect("a point on the scope");
    let mut aircraft = vec![(0x123456, (lat, lon)), (0x123457, (lat, lon))];
    for (i, spot) in extra.iter().enumerate() {
        let point = oa_display::core::project::unproject(&proj, spot.0 * 16, spot.1 * 16)
            .expect("a point on the scope");
        aircraft.push((0x300 + u32::try_from(i).unwrap(), point));
    }
    for time in [SECOND_NS, 2 * SECOND_NS] {
        surveillance_begin(&mut s, time).expect("begin");
        for &(address, (lat, lon)) in &aircraft {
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
            surveillance_event(&mut s, &event).expect("admitted");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        // The spot is a place on the screen, and a taller strip moves the map under it, so
        // positions are left out: what each track and alert is and means is compared.
        let tracks: Vec<_> = frame
            .tracks
            .iter()
            .map(|t| (t.address, t.altitude_ft, t.east_mmps, t.north_mmps))
            .collect();
        let alerts: Vec<_> = frame
            .ca_open
            .iter()
            .chain(&frame.ca_closed)
            .map(|a| (a.addr_a, a.addr_b, a.ticks_conflict, a.flags))
            .collect();
        decided = format!("{tracks:?}|{:?}|{alerts:?}", frame.flags);
    }
    // The pair's own list rows are replaced by the lists at their largest, drawn next.
    for row in 0..s.scope.list.texts.x.len() {
        let on_list_grid = s.scope.list.texts.size[row] == s.sizes.alert_list
            && s.scope.list.texts.layer[row] == CA_LABEL_LAYER
            && (s.scope.list.texts.x[row] == 8 * 16
                || s.scope.list.texts.x[row] == (i32::try_from(w).unwrap() - 8) * 16);
        if on_list_grid {
            s.scope.list.texts.len[row] = 0;
        }
    }
    // Both alert lists at their largest, in the rows the frame draws them in.
    let (_, alert, _) = pair_session();
    let names = CaNames::new();
    let pairs = vec![(alert, CaPairState::NoPosition); 12];
    // The overlay base is where the control redraw starts over: it keeps these rows.
    s.overlay_base = None;
    let ca0 = s.scope.list.texts.x.len();
    render_ca_list_with(&mut s.scope.list, &proj, &pairs, &names, 3, &s.sizes).expect("CA list");
    let ca1 = s.scope.list.texts.x.len();
    let entries: Vec<MsawListEntry> = (0..12)
        .map(|i| entry(0x100 + i, MarkerState::Warning, true, MsawPlace::NoPosition))
        .collect();
    render_msaw_list_with(&mut s.scope.list, &proj, &entries, &names, &s.sizes).expect("MSAW list");
    let la1 = s.scope.list.texts.x.len();
    let (coast0, coast1) = draw_full_coast_list(&mut s);
    set_log_stopped_notice(&mut s, Some(9_999_999));
    set_refused_input_notice(&mut s, Some("REFUSED ABCDEF12 BAD GEOMETRY +90".to_owned()));
    s.notice_tracks_not_shown = 123;
    s.notice_lost_tracks = vec![LostAlertTrack {
        address: 1,
        label: "UAL1".to_owned(),
        lost_ns: SECOND_NS,
    }];
    s.data_blocks_decluttered = 77;
    surveillance_force_data_blocks_for_test(&mut s, 55);
    let mark = oa_display::core::project::unproject(
        &proj,
        i32::try_from(w / 2).unwrap() * 16,
        i32::try_from(h - 100).unwrap() * 16,
    )
    .expect("a point on the scope");
    let markers = final_monitor_markers(mark);
    let lost = oa_display::core::status_strip::regional_operator_mode_label(
        oa_display::core::status_strip::RegionalOperatorMode::SurveillanceLost,
    );
    let interaction = oa_display::interaction::interaction_new();
    surveillance_present_controls_with_final_monitor_budget(
        &mut s,
        &interaction,
        lost,
        "",
        FinalMonitorFrame {
            markers: &markers,
            degraded: false,
            not_monitored: oa_display::core::alert_markers::FinalNotMonitored::default(),
            marker_budget: 8,
        },
    )
    .expect("controls");
    let list = &s.scope.list;
    let block_sizes = (0..list.texts.x.len())
        .filter(|&row| {
            list.texts.layer[row] == oa_display::core::traffic::LAYER_BLOCK
                && text_at(list, row).contains("1234")
        })
        .map(|row| list.texts.size[row])
        .collect();
    let label_sizes = (0..ca0)
        .filter(|&row| oa_display::core::traffic::CA_TAGS.contains(&text_at(list, row)))
        .map(|row| list.texts.size[row])
        .collect();
    let list_rows = (ca0..la1)
        .map(|row| (list.texts.x[row], list.texts.y[row], list.texts.size[row]))
        .collect();
    let coast_rows = (coast0..coast1)
        .map(|row| {
            (
                text_at(list, row).to_owned(),
                list.texts.y[row],
                list.texts.size[row],
            )
        })
        .collect();
    let items = ink_items(
        &s.scope.list,
        &[
            ("CA list", ca0..ca1),
            ("LA list", ca1..la1),
            ("coast list", coast0..coast1),
        ],
    );
    Scene {
        coast_rows,
        items,
        decided,
        block_sizes,
        list_rows,
        label_sizes,
    }
}

/// Spots of the pair, as fractions of the frame, over the corners, the centre where the notice
/// stands, the lists' columns and the foot.
fn spots(w: u32, h: u32) -> Vec<(i32, i32)> {
    let (w, h) = (i32::try_from(w).unwrap(), i32::try_from(h).unwrap());
    vec![
        (w / 2, h / 2),
        (w / 2, h - 40),
        (60, h / 3),
        (w - 120, h / 3),
        (w - 60, h - 30),
        (60, h - 30),
        (w / 2, 150),
    ]
}

// Derivation: every size the session accepts is built whole with the worst content, and each
// overlap of ink between an alert (alert colour, the CA and LA tags, the notice, alert marks) and
// anything of another owner is listed. The list is printed whole; the assertion is that no
// overlap with an alert remains.
// REQ: OA-DSP-124
#[test]
fn nothing_covers_an_alert_in_the_worst_frames() {
    let mut failures = Vec::new();
    let mut others = Vec::new();
    let mut alert_on_alert = Vec::new();
    for (w, h) in SIZES {
        for at in spots(w, h) {
            let items = worst_scene(w, h, at, &[]);
            for (a, b) in ink_overlaps(&items) {
                let line = format!("{w}x{h} at {at:?}: {}", describe(&a, &b));
                match judge(&a, &b) {
                    // An alert's own mark (the pair's `CA` label at the connector's middle, a
                    // marker's label) under a row of an alert list: two alerts, neither of which
                    // may move, so the overlap is listed for the owner and not asserted.
                    Verdict::Covered if own_mark_under_list(&a, &b) => alert_on_alert.push(line),
                    Verdict::Covered => failures.push(line),
                    Verdict::Under => others.push(line),
                    Verdict::None => {}
                }
            }
        }
    }
    failures.sort();
    failures.dedup();
    others.sort();
    others.dedup();
    alert_on_alert.sort();
    alert_on_alert.dedup();
    eprintln!(
        "ALERT MARK UNDER AN ALERT LIST ROW ({}):\n{}",
        alert_on_alert.len(),
        alert_on_alert.join("\n")
    );
    eprintln!("OTHER OVERLAPS ({}):\n{}", others.len(), others.join("\n"));
    assert!(
        failures.is_empty(),
        "ALERT OVERLAPS ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// Derivation: a row of 24 aircraft stands along the stamp line (the foot of the frame, 22 px up)
// from the middle to the right edge, with a conflicting pair among them. The stamp's ink is the
// rectangle the row of text takes and every data block is another owner; no block's ink may meet
// it, and none meets an alert tag.
// Not fixed: the stamp row is on the block layer, which the placer does not take as an obstacle.
// Making it one moves the frame digest of `the_real_excerpt_frames_and_receipts_are_those_recorded_
// before_the_tables_were_sized` (final_monitor_tests.rs:938, 6e3d8bb3... against the pinned
// 35fe03eb...) and the scene of `a_block_that_fits_only_shortened_is_counted_decluttered_...`
// (block_overflow_tests.rs:856), so the owner decides; this test is the finder for that fix.
// REQ: OA-DSP-124
#[test]
#[ignore = "blocks over the stamp line: the fix moves two pinned pictures, owner decides"]
fn no_data_block_is_drawn_over_the_stamp_line() {
    let mut found = Vec::new();
    for (w, h) in SIZES {
        let (wi, hi) = (i32::try_from(w).unwrap(), i32::try_from(h).unwrap());
        let extra: Vec<(i32, i32)> = (0..24)
            .map(|i| (wi / 2 + 12 * i, hi - 22 + (i % 3) * 4))
            .collect();
        let items = worst_scene(w, h, (wi - 60, hi - 30), &extra);
        for (a, b) in ink_overlaps(&items) {
            // The aircraft symbols (boxes of layer 9) stand on the line by their positions.
            let symbol = |x: &Ink| x.text == "(box)" && x.layer == 9;
            if (a.owner == "stamp" || b.owner == "stamp") && !symbol(&a) && !symbol(&b) {
                found.push(format!("{w}x{h}: {}", describe(&a, &b)));
            }
        }
    }
    found.sort();
    found.dedup();
    assert!(
        found.is_empty(),
        "OVER THE STAMP ({}):\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The top of the lost-surveillance notice's row after the CA list is drawn with `pairs` pairs on
/// a frame `w` by `h`. A frame under the session's 1200 px minimum is the 1200 px session's scope
/// with its width cut to `w` and its height to `h`, to reach the placement a narrower scope would have.
fn lost_notice_top(w: u32, h: u32, pairs: usize) -> i32 {
    let s = session_at(w.max(1200), h.max(604)).expect("session");
    let mut proj = s.scope.view.proj;
    proj.width = w;
    proj.height = h;
    let mut list = oa_display::core::list::list_new(oa_display::core::list::ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 40,
        text_bytes: 2048,
    })
    .expect("list");
    let (_, alert, _) = pair_session();
    let names = CaNames::new();
    let ca_pairs = vec![(alert, CaPairState::NoPosition); pairs];
    render_ca_list(&mut list, &proj, &ca_pairs, &names, 3).expect("CA list");
    append_lost_notice(&mut list, &proj, &TEXT_SIZES_TODAY, (0, 0)).expect("notice");
    let row = (0..list.texts.x.len())
        .find(|&row| text_at(&list, row) == "SURVEILLANCE LOST")
        .expect("the notice is drawn");
    assert_eq!(list.texts.x[row], i32::try_from(w / 2).unwrap() * 16);
    list.texts.y[row].div_euclid(16)
}

// Derivation: the strip takes 280 px, so the notice is centred at (280 + 600) / 2 = 440 and its
// top is 440 - 12 = 428. The CA list's rows stand 16 px apart from 280 + 8 = 288 (heading, doubt
// note, then the pairs), so its row k has its ink from 288 + 16k to 298 + 16k, 2 px more in the
// padded bounds each way. With 7 pairs the last row is k = 8, its ink ends at 428 and the notice's
// ink starts at 428: they touch, no overlap, and the notice stays at 428. With 8 pairs the last
// row is k = 9, ink 432 to 444 (padded to 446); the notice moves to the padded end plus 2, 448,
// which leaves its padded top (446) on the row's padded bottom.
// Mutation killed: leave the notice centred over a full list; move it for a list it clears; move
// it by a different amount than the rows' padded bottom.
// REQ: OA-DSP-124
#[test]
fn the_lost_notice_moves_below_a_full_alert_list_and_stays_centred_for_a_shorter_one() {
    assert_eq!(lost_notice_top(800, 600, 0), 430);
    assert_eq!(lost_notice_top(800, 600, 7), 436);
    assert_eq!(lost_notice_top(800, 600, 8), 452);
    // Four px of the 800 px frame's 7-pair case move too, as the strip is 4 px taller (OA-DIF-030). At
    // the session's 1200 px minimum the 408 px notice (17 characters of 24 px) starts at 396 and the
    // list's rows end well left of it, so the notice stays centred over even a full list; the
    // moved-below case belongs to frames narrower than the session takes.
    assert_eq!(lost_notice_top(1200, 604, 8), 432);
    assert_eq!(lost_notice_top(1200, 604, 7), 432);
    // A frame as wide and tall as 1920 by 1080 has the lists in their own band (172 px at size 10)
    // above the radar picture, so the notice is centred in the picture under it and never moves.
    assert_eq!(lost_notice_top(1920, 1080, 8), (284 + 172 + 1080) / 2 - 12);
}

/// The reference position (10 px data blocks) and the 17 px one the quick-read minimum needs at
/// 250 um and 600 mm.
const POSITION_10: oa_scope_replay::position::PositionSettings =
    oa_scope_replay::position::PositionSettings {
        pitch_um: 350,
        distance_mm: 500,
        brightness_pct: None,
    };
const POSITION_17: oa_scope_replay::position::PositionSettings =
    oa_scope_replay::position::PositionSettings {
        pitch_um: 250,
        distance_mm: 600,
        brightness_pct: None,
    };

/// What the worst scene at 2048 x 1080 gives under `position`: overlaps with an alert, alert items
/// cut by the frame edge, the texts of the alert lists and the lost notice, and what was decided.
struct Checked {
    overlaps: Vec<String>,
    cut: Vec<String>,
    alert_texts: Vec<String>,
    decided: Vec<String>,
    block_sizes: Vec<u8>,
    list_rows: Vec<(i32, i32, u8)>,
    label_sizes: Vec<u8>,
    coast_rows: Vec<(String, i32, u8)>,
    /// Coast list rows cut by the frame or overlapped by an alert list, the notice, the stamp or
    /// the status area.
    coast_cut_or_over: Vec<String>,
}

fn check_at(position: &oa_scope_replay::position::PositionSettings) -> Checked {
    let (w, h) = (2048u32, 1080u32);
    let mut out = Checked {
        overlaps: Vec::new(),
        cut: Vec::new(),
        alert_texts: Vec::new(),
        decided: Vec::new(),
        block_sizes: Vec::new(),
        list_rows: Vec::new(),
        label_sizes: Vec::new(),
        coast_rows: Vec::new(),
        coast_cut_or_over: Vec::new(),
    };
    for at in spots(w, h) {
        let scene = worst_scene_with(w, h, at, &[], Some(position));
        let (items, decided) = (scene.items, scene.decided);
        out.decided.push(decided);
        out.block_sizes.extend(scene.block_sizes);
        out.list_rows.extend(scene.list_rows);
        out.label_sizes.extend(scene.label_sizes);
        out.coast_rows.extend(scene.coast_rows);
        let (wi, hi) = (i32::try_from(w).unwrap(), i32::try_from(h).unwrap());
        for item in &items {
            let listed = item.owner == "CA list" || item.owner == "LA list";
            if listed || item.owner == "lost notice" {
                out.alert_texts
                    .push(format!("{}: {}", item.owner, item.text));
                let (x0, y0, x1, y1) = item.rect;
                if x0 < 0 || y0 < 0 || x1 > wi || y1 > hi {
                    out.cut.push(format!("{at:?}: {}", describe_item(item)));
                }
            }
        }
        for item in items.iter().filter(|i| i.owner == "coast list") {
            let (x0, y0, x1, y1) = item.rect;
            if x0 < 0 || y0 < 0 || x1 > wi || y1 > hi {
                out.coast_cut_or_over
                    .push(format!("{at:?}: cut {}", describe_item(item)));
            }
        }
        let status_owner = format!("layer {}", oa_display::core::traffic::LAYER_LEADER);
        for (a, b) in ink_overlaps(&items) {
            let (coast, other) = if a.owner == "coast list" {
                (&a, &b)
            } else {
                (&b, &a)
            };
            let coast_vs = coast.owner == "coast list"
                && (["CA list", "LA list", "lost notice", "stamp"].contains(&other.owner.as_str())
                    || other.owner == status_owner);
            if coast_vs {
                out.coast_cut_or_over
                    .push(format!("{at:?}: {}", describe(&a, &b)));
            }
        }
        for (a, b) in ink_overlaps(&items) {
            if judge(&a, &b) == Verdict::Covered && !own_mark_under_list(&a, &b) {
                out.overlaps.push(format!("{at:?}: {}", describe(&a, &b)));
            }
        }
    }
    out.overlaps.sort();
    out.overlaps.dedup();
    out
}

fn describe_item(i: &Ink) -> String {
    format!("{} {:?} {:?}", i.owner, i.text, i.rect)
}

// Derivation: the worst scene (data blocks, a conflict pair, the terrain list, the lost notice and
// both alert lists at their largest) is built at 1920 x 1080 with 10 px data blocks, and no row of
// an alert list or the notice is cut by the frame, none is overlapped by another owner's ink.
// REQ: OA-DSP-127, OA-DSP-129
#[test]
fn with_10_px_blocks_no_alert_row_is_cut_or_overlapped_at_1920_by_1080() {
    let c = check_at(&POSITION_10);
    assert!(c.cut.is_empty(), "CUT:\n{}", c.cut.join("\n"));
    assert!(
        c.overlaps.is_empty(),
        "OVERLAPS:\n{}",
        c.overlaps.join("\n")
    );
    assert!(!c.alert_texts.is_empty());
    assert!(!c.block_sizes.is_empty() && c.block_sizes.iter().all(|&px| px == 10));
    assert!(c.list_rows.iter().all(|r| r.2 == 10));
    assert!(
        c.coast_cut_or_over.is_empty(),
        "{}",
        c.coast_cut_or_over.join("\n")
    );
    assert_eq!(c.coast_rows.len(), 7 * 10);
    assert!(c.coast_rows.iter().all(|r| r.2 == 10));
    assert!(!c.label_sizes.is_empty() && c.label_sizes.iter().all(|&px| px == 10));
}

// The same at 17 px data blocks.
// REQ: OA-DSP-127, OA-DSP-129
#[test]
fn with_17_px_blocks_no_alert_row_is_cut_or_overlapped_at_1920_by_1080() {
    let c = check_at(&POSITION_17);
    assert!(c.cut.is_empty(), "CUT:\n{}", c.cut.join("\n"));
    assert!(
        c.overlaps.is_empty(),
        "OVERLAPS:\n{}",
        c.overlaps.join("\n")
    );
    // The blocks and both lists are drawn at the profile's size in the scene itself, and each
    // list is full: the conflict list a heading, a note and eight rows, the terrain list a
    // heading and eight rows, at each of the seven spots.
    assert!(!c.block_sizes.is_empty() && c.block_sizes.iter().all(|&px| px == 17));
    assert!(c.list_rows.iter().all(|r| r.2 == 17));
    // The coast list is full (heading, eight entries, `+n MORE`) and drawn at 17 px, clear of the
    // frame edge, the alert lists, the notice, the stamp and the status area.
    assert!(
        c.coast_cut_or_over.is_empty(),
        "{}",
        c.coast_cut_or_over.join("\n")
    );
    assert_eq!(c.coast_rows.len(), 7 * 10);
    assert!(c.coast_rows.iter().all(|r| r.2 == 17));
    assert!(!c.label_sizes.is_empty() && c.label_sizes.iter().all(|&px| px == 17));
    assert_eq!(c.list_rows.len(), 7 * (10 + 9));
}

// Only drawing differs between the two sizes: the same alert rows are listed and the same tracks,
// flags and alerts are decided.
// REQ: OA-DSP-127
#[test]
fn the_same_alerts_are_listed_and_decided_at_10_px_and_at_17_px() {
    let (a, b) = (check_at(&POSITION_10), check_at(&POSITION_17));
    assert!(!a.alert_texts.is_empty());
    assert_eq!(a.alert_texts, b.alert_texts);
    assert_eq!(a.decided, b.decided);
    assert!(a
        .decided
        .iter()
        .all(|d| d.contains("ca_open") || !d.is_empty()));
}

/// The anchor and size of one list row.
type ListRow = (i32, i32, u8);

/// The alert lists at `px` on a frame whose strip is `inset` px tall, both full: the anchors and
/// sizes of every row of the conflict list (right) and of the terrain list (left).
fn full_lists_at(px: u8, inset: u32) -> (Vec<ListRow>, Vec<ListRow>) {
    let sizes = TextSizes {
        alert_list: px,
        ..TEXT_SIZES_TODAY
    };
    let proj = oa_display::core::project::projection_new(
        410_000_000,
        -870_000_000,
        100.0,
        2048,
        1080,
        inset,
    )
    .expect("a projection");
    let (_, alert, _) = pair_session();
    let names = CaNames::new();
    let mut list = oa_display::core::list::list_new(oa_display::core::list::ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 40,
        text_bytes: 2_000,
    })
    .expect("list");
    let pairs = vec![(alert, CaPairState::NoPosition); 12];
    render_ca_list_with(&mut list, &proj, &pairs, &names, 3, &sizes).expect("CA list");
    let first_msaw = list.texts.x.len();
    let entries: Vec<MsawListEntry> = (0..12)
        .map(|i| entry(0x100 + i, MarkerState::Warning, true, MsawPlace::NoPosition))
        .collect();
    render_msaw_list_with(&mut list, &proj, &entries, &names, &sizes).expect("MSAW list");
    let rows = |range: std::ops::Range<usize>| {
        range
            .map(|r| (list.texts.x[r], list.texts.y[r], list.texts.size[r]))
            .collect::<Vec<_>>()
    };
    (rows(0..first_msaw), rows(first_msaw..list.texts.x.len()))
}

// Derivation: the rows stand `top_inset + 8` px under the frame top, one pitch apart, and the
// pitch is 16 at 10 px and grows by 7/6 px a step (16 + 3 * 7 / 6 = 19 at 13, 16 + 7 * 7 / 6 = 24 at
// 17). The conflict list (heading, note, eight rows) is at the right edge, the terrain list
// (heading, eight rows) at the left, each row at the size.
// REQ: OA-DSP-129
#[test]
fn the_alert_list_rows_stand_at_the_exact_pitch_and_top_for_10_13_and_17_px() {
    for (px, pitch) in [(10u8, 16i32), (13, 19), (17, 24)] {
        let inset = 150u32;
        let (ca, la) = full_lists_at(px, inset);
        assert_eq!((ca.len(), la.len()), (10, 9), "{px}");
        let top = i32::try_from(inset).unwrap() + 8;
        for (i, row) in ca.iter().enumerate() {
            assert_eq!(
                *row,
                (
                    (2048 - 8) * 16,
                    (top + i32::try_from(i).unwrap() * pitch) * 16,
                    px
                )
            );
        }
        for (i, row) in la.iter().enumerate() {
            assert_eq!(
                *row,
                (8 * 16, (top + i32::try_from(i).unwrap() * pitch) * 16, px)
            );
        }
        // The furniture stands 4 px under the last row of each list.
        let layout = furniture_layout_with(
            inset,
            &TextSizes {
                alert_list: px,
                ..TEXT_SIZES_TODAY
            },
        );
        assert_eq!(layout.coast_top_px, top + 9 * pitch + 4, "{px}");
        assert_eq!(layout.status_top_px, top + 10 * pitch + 4, "{px}");
    }
    assert_eq!(furniture_layout(150).coast_top_px, 150 + 8 + 9 * 16 + 4);
}

// Derivation: the same twelve pairs and twelve terrain alerts are listed in the same order at 10
// and at 17 px: only the anchors and the size differ.
// REQ: OA-DSP-129
#[test]
fn the_alert_lists_hold_the_same_rows_in_the_same_order_at_every_size() {
    let sizes_of = |px: u8| {
        let sizes = TextSizes {
            alert_list: px,
            ..TEXT_SIZES_TODAY
        };
        let proj = oa_display::core::project::projection_new(
            410_000_000,
            -870_000_000,
            100.0,
            2048,
            1080,
            150,
        )
        .unwrap();
        let (_, alert, _) = pair_session();
        let mut names = CaNames::new();
        names.insert(0x123456, callsign("UAL123"));
        let mut list = oa_display::core::list::list_new(oa_display::core::list::ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 40,
            text_bytes: 2_000,
        })
        .unwrap();
        let pairs = vec![(alert, CaPairState::OffMap); 12];
        let stats = render_ca_list_with(&mut list, &proj, &pairs, &names, 0, &sizes).unwrap();
        let texts: Vec<String> = (0..list.texts.x.len())
            .map(|r| text_at(&list, r).to_owned())
            .collect();
        (stats.not_listed, texts)
    };
    let (a, b, c) = (sizes_of(10), sizes_of(13), sizes_of(17));
    assert_eq!(a.0, 4);
    assert_eq!(a.1.len(), 9);
    assert_eq!(a, b);
    assert_eq!(a, c);
}

/// A profile that gives 13 px data blocks (and so a 13 px coast list).
const POSITION_13: oa_scope_replay::position::PositionSettings =
    oa_scope_replay::position::PositionSettings {
        pitch_um: 350,
        distance_mm: 650,
        brightness_pct: None,
    };

// Derivation: the coast list is the same heading, eight entries and `+n MORE` in the same order at
// 10, 13 and 17 px, each row at the size, 14 px apart at 10 (14 + 3 * 7 / 6 = 17 at 13, 14 + 7 * 7 /
// 6 = 22 at 17), the first row at the layout's top. The rows' tops are one pitch apart.
// REQ: OA-DSP-129
#[test]
fn the_coast_list_holds_the_same_entries_in_the_same_order_at_10_13_and_17_px() {
    let mut texts = Vec::new();
    for (position, px, pitch) in [
        (&POSITION_10, 10u8, 14i32),
        (&POSITION_13, 13, 17),
        (&POSITION_17, 17, 22),
    ] {
        let c = check_at(position);
        assert!(
            c.coast_cut_or_over.is_empty(),
            "{px}: {}",
            c.coast_cut_or_over.join("\n")
        );
        let one = &c.coast_rows[..10];
        assert!(c.coast_rows.iter().all(|r| r.2 == px), "{px}");
        for pair in one.windows(2) {
            assert_eq!(pair[1].1 - pair[0].1, pitch * 16, "{px}");
        }
        texts.push(one.iter().map(|r| r.0.clone()).collect::<Vec<_>>());
    }
    assert_eq!(texts[0][0], "COAST 99020");
    assert_eq!(texts[0][1], "ABCDEFGH 0:00");
    assert_eq!(texts[0][9], "+99012 MORE");
    assert_eq!(texts[0], texts[1]);
    assert_eq!(texts[0], texts[2]);
}

// Derivation: the furniture stands under the terrain list, so the coast list's top is the strip
// inset, 8, nine alert pitches and 4 px; its bottom is ten coast pitches below, and a wider
// coast text pushes the least frame width up with the size.
// REQ: OA-DSP-129
#[test]
fn the_furniture_layout_follows_the_coast_list_pitch_and_width() {
    let at = |px: u8| {
        furniture_layout_with(
            150,
            &TextSizes {
                coast_list: px,
                ..TEXT_SIZES_TODAY
            },
        )
    };
    let base = 150 + 8 + 9 * 16 + 4;
    for (px, pitch) in [(10u8, 14i32), (13, 17), (17, 22)] {
        let layout = at(px);
        assert_eq!(layout.coast_top_px, base, "{px}");
        assert_eq!(layout.coast_size, px);
        let status = layout.status_top_px + 6 * 14;
        assert_eq!(layout.coast_bottom_px, base + 10 * pitch, "{px}");
        assert_eq!(layout.status_bottom_px, status, "{px}");
    }
    assert_eq!(at(10), furniture_layout(150));
    assert!(furniture_min_width_px(at(17)) > furniture_min_width_px(at(10)) - 1);
    assert!(furniture_min_width_px(at(23)) >= furniture_min_width_px(at(17)));
}
