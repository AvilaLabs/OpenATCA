//! Controller tools drawn over live traffic: the range and bearing line, the halo ring, the
//! minimum-separation readout, the history trail length, and the guarantee that no tool means
//! no change. Synthetic scene near Chicago. Set `OA_CTL_FRAME_OUT` to a file name to write the
//! tool frame as a PPM.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::ctl_tools::*;
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{project, projection_new, Projection};
use oa_display::raster::{frame_digest, frame_len, rasterize, FrameSpec};
use oa_display::traffic::*;
use oa_geo::{wgs84, LatLon};

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const NM: f64 = 1852.0;

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn offset(from: (i32, i32), az: f64, nm: f64) -> (i32, i32) {
    let p = wgs84()
        .direct(
            LatLon::new(f64::from(from.0) * 1e-7, f64::from(from.1) * 1e-7).unwrap(),
            az,
            nm * NM,
        )
        .unwrap()
        .position;
    (
        (p.lat() * 1e7).round() as i32,
        (p.lon() * 1e7).round() as i32,
    )
}

fn target(addr: u32, at: (i32, i32), gs_dkt: u16, track_ddeg: u16) -> Target {
    Target {
        lat_e7: at.0,
        lon_e7: at.1,
        track_ddeg,
        gs_dkt,
        alt_ft: NO_ALT,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: [0; 8],
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

fn set_of(ts: &[Target]) -> TargetSet {
    let mut set = targets_new(ts.len()).unwrap();
    for t in ts {
        targets_push(&mut set, t).unwrap();
    }
    set
}

/// Traffic, then the tools, on one list with room for both.
fn frame(set: &TargetSet, tools: &CtlTools) -> (DisplayList, CtlStats) {
    let p = proj();
    let caps = caps_add(
        &traffic_caps(targets_capacity(set), &DEFAULT_STYLE).unwrap(),
        &ctl_caps(),
    )
    .unwrap();
    let mut l = list_new(caps).unwrap();
    build_traffic(&mut l, &p, &wgs84(), set, &DEFAULT_STYLE).unwrap();
    let st = append_ctl_tools(&mut l, &p, &targets_columns(set), tools).unwrap();
    (l, st)
}

fn texts_on_layer(l: &DisplayList) -> Vec<String> {
    (0..l.texts.x.len())
        .filter(|&i| l.texts.layer[i] == LAYER_CTL)
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            l.text[s..s + n].to_string()
        })
        .collect()
}

fn pixels(l: &DisplayList) -> Vec<u8> {
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    let mut buf = vec![0u8; frame_len(&spec)];
    rasterize(l, &spec, &mut buf).unwrap();
    buf
}

fn pair() -> (Target, Target) {
    // A flies north at 300 kt; B starts 10 NM east and 2 NM north of A and flies south at 300 kt.
    let a = target(0xA1, ORD, 3000, 0);
    let b_at = offset(offset(ORD, 0.0, 2.0), 90.0, 10.0);
    (a, target(0xB2, b_at, 3000, 1800))
}

// REQ: OA-DSP-117
#[test]
fn an_entry_is_off_the_scope_when_any_target_it_names_is_not_displayed() {
    let (a, b) = pair();
    let set = set_of(&[a, b]);
    let cols = targets_columns(&set);
    let t = Anchor::Target;
    let point = Anchor::Point {
        lat_e7: ORD.0,
        lon_e7: ORD.1,
    };
    let off = |c| ctl_target_off_scope(c, &cols);
    assert!(!off(CtlCommand::Line(t(0xA1), t(0xB2))));
    assert!(off(CtlCommand::Line(t(0xA1), t(0xC3))));
    assert!(off(CtlCommand::Line(t(0xC3), t(0xA1))));
    assert!(!off(CtlCommand::Line(t(0xA1), point)));
    assert!(off(CtlCommand::Line(point, t(0xC3))));
    assert!(!off(CtlCommand::Halo(0xA1, 10)));
    assert!(off(CtlCommand::Halo(0xC3, 10)));
    assert!(!off(CtlCommand::Sep(0xA1, 0xB2)));
    assert!(off(CtlCommand::Sep(0xA1, 0xC3)));
    assert!(off(CtlCommand::Sep(0xC3, 0xB2)));
    assert!(!off(CtlCommand::Trail(5)));
    assert!(!off(CtlCommand::Look(*b"ZAU12\0\0\0")));
    assert!(!off(CtlCommand::Clear(CtlKind::All)));
}

// REQ: OA-DSP-117
#[test]
fn a_stored_tool_for_an_absent_target_draws_nothing_and_draws_when_the_target_returns() {
    let (a, b) = pair();
    let mut tools = CtlTools::default();
    ctl_apply(
        &mut tools,
        CtlCommand::Line(Anchor::Target(0xA1), Anchor::Target(0xB2)),
    )
    .unwrap();
    let (absent, st) = frame(&set_of(&[a]), &tools);
    assert_eq!((st.lines, st.lost), (0, 1));
    assert!(texts_on_layer(&absent).is_empty());
    let (back, st) = frame(&set_of(&[a, b]), &tools);
    assert_eq!((st.lines, st.lost), (1, 0));
    assert_eq!(texts_on_layer(&back).len(), 1);
}

// REQ: OA-DSP-117
#[test]
fn no_tool_appends_nothing_and_the_frame_is_the_traffic_frame() {
    let (a, b) = pair();
    let set = set_of(&[a, b]);
    let p = proj();
    let mut bare = list_new(traffic_caps(2, &DEFAULT_STYLE).unwrap()).unwrap();
    build_traffic(&mut bare, &p, &wgs84(), &set, &DEFAULT_STYLE).unwrap();
    let (l, st) = frame(&set, &CtlTools::default());
    assert_eq!(st, CtlStats::default());
    assert_eq!(pixels(&l), pixels(&bare));
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    assert_eq!(
        frame_digest(&spec, &pixels(&l)).unwrap(),
        frame_digest(&spec, &pixels(&bare)).unwrap()
    );
}

// REQ: OA-DSP-114
#[test]
fn range_bearing_halo_and_separation_draw_with_their_readouts() {
    let (a, b) = pair();
    let set = set_of(&[a, b]);
    let mut t = CtlTools::default();
    ctl_apply(
        &mut t,
        CtlCommand::Line(Anchor::Target(0xA1), Anchor::Target(0xB2)),
    )
    .unwrap();
    ctl_apply(&mut t, CtlCommand::Halo(0xA1, 30)).unwrap();
    ctl_apply(&mut t, CtlCommand::Sep(0xA1, 0xB2)).unwrap();
    let (l, st) = frame(&set, &t);
    assert_eq!(
        (st.lines, st.halos, st.seps, st.lost),
        (1, 1, 1, 0),
        "{st:?}"
    );
    let texts = texts_on_layer(&l);
    // 10.2 NM: 10 east, 2 north; true bearing 079T.
    assert!(texts.iter().any(|s| s == "10.2 NM 079T"), "{texts:?}");
    assert!(texts.iter().any(|s| s == "MIN 10.0 NM 0:12"), "{texts:?}");
    // The ring is 3 NM about A, drawn in the target colour, on the tools layer.
    let ring: Vec<usize> = (0..l.circles.x.len())
        .filter(|&i| l.circles.layer[i] == LAYER_CTL)
        .collect();
    assert_eq!(ring.len(), 1);
    let i = ring[0];
    let p = proj();
    let centre = project(&p, ORD.0, ORD.1).unwrap();
    assert_eq!((l.circles.x[i], l.circles.y[i]), centre);
    let want = project(&p, offset(ORD, 90.0, 3.0).0, offset(ORD, 90.0, 3.0).1).unwrap();
    let want_r = f64::from(want.0 - centre.0).hypot(f64::from(want.1 - centre.1));
    assert!((f64::from(l.circles.r[i]) - want_r).abs() < 16.0);
    // Only palette colours, never the alert colour.
    for c in l
        .lines
        .colour
        .iter()
        .chain(&l.circles.colour)
        .chain(&l.texts.colour)
    {
        assert!(*c < pal::PALETTE_LEN as u8);
    }
    for i in 0..l.lines.x0.len() {
        if l.lines.layer[i] == LAYER_CTL {
            assert_eq!(l.lines.colour[i], pal::TARGET);
        }
    }
    if let Ok(path) = std::env::var("OA_CTL_FRAME_OUT") {
        let spec = FrameSpec {
            width: 800,
            height: 600,
            stride: 3200,
        };
        let mut f = std::fs::File::create(path).unwrap();
        oa_display::ppm::write_ppm(&mut f, &spec, &pixels(&l)).unwrap();
    }
}

// REQ: OA-DSP-140
#[test]
fn a_single_ring_is_drawn_without_entering_a_tool_and_only_for_a_displayed_target() {
    let (a, b) = pair();
    let set = set_of(&[a, b]);
    let p = proj();
    let caps = caps_add(
        &traffic_caps(targets_capacity(&set), &DEFAULT_STYLE).unwrap(),
        &ctl_caps(),
    )
    .unwrap();
    let mut l = list_new(caps).unwrap();
    build_traffic(&mut l, &p, &wgs84(), &set, &DEFAULT_STYLE).unwrap();
    let before = l.circles.x.len();
    let cols = targets_columns(&set);
    // A target that is not on the scope draws nothing.
    assert!(!append_halo(&mut l, &p, &cols, 0xC3, 30).unwrap());
    assert_eq!(l.circles.x.len(), before);
    // A displayed one gets the 3 NM ring the halo tool would draw, in the tool layer.
    assert!(append_halo(&mut l, &p, &cols, 0xA1, 30).unwrap());
    assert_eq!(l.circles.x.len(), before + 1);
    let i = before;
    assert_eq!(l.circles.layer[i], LAYER_CTL);
    assert_eq!(l.circles.colour[i], pal::TARGET);
    let mut t = CtlTools::default();
    ctl_apply(&mut t, CtlCommand::Halo(0xA1, 30)).unwrap();
    let (tool, _) = frame(&set, &t);
    let j = (0..tool.circles.x.len())
        .find(|&k| tool.circles.layer[k] == LAYER_CTL)
        .unwrap();
    assert_eq!(
        (l.circles.x[i], l.circles.y[i], l.circles.r[i]),
        (tool.circles.x[j], tool.circles.y[j], tool.circles.r[j])
    );
}

// REQ: OA-DSP-115
#[test]
fn the_tools_follow_the_targets_and_a_missing_target_is_counted() {
    let (a, b) = pair();
    let mut t = CtlTools::default();
    ctl_apply(
        &mut t,
        CtlCommand::Line(Anchor::Target(0xA1), Anchor::Target(0xB2)),
    )
    .unwrap();
    ctl_apply(&mut t, CtlCommand::Halo(0xB2, 50)).unwrap();
    let (l0, _) = frame(&set_of(&[a, b]), &t);
    // B moves 3 NM north: the line end, the readout and the ring move with it.
    let b2 = target(0xB2, offset((b.lat_e7, b.lon_e7), 0.0, 3.0), 3000, 1800);
    let (l1, st1) = frame(&set_of(&[a, b2]), &t);
    assert_eq!(st1.lost, 0);
    assert_ne!(texts_on_layer(&l0), texts_on_layer(&l1));
    let ring = |l: &DisplayList| {
        (0..l.circles.x.len())
            .find(|&i| l.circles.layer[i] == LAYER_CTL)
            .map(|i| (l.circles.x[i], l.circles.y[i]))
            .unwrap()
    };
    assert_ne!(ring(&l0), ring(&l1));
    // B off the scope: both tools are kept, nothing is drawn for them, the loss is counted.
    let (l2, st2) = frame(&set_of(&[a]), &t);
    assert_eq!((st2.lines, st2.halos, st2.lost), (0, 0, 2));
    assert!(texts_on_layer(&l2).is_empty());
}

// REQ: OA-DSP-115
#[test]
fn the_history_trail_length_is_the_controllers_up_to_ten() {
    let mut a = target(0xA1, ORD, 3000, 0);
    for k in 0..10 {
        a.trail[k] = offset(ORD, 180.0, 0.5 * (k as f64 + 1.0));
    }
    a.trail_len = 10;
    let set = set_of(&[a]);
    let p = proj();
    let dots = |n: u8| {
        let style = TrafficStyle {
            trail_n: n,
            ..DEFAULT_STYLE
        };
        let mut l = list_new(traffic_caps(1, &style).unwrap()).unwrap();
        let st = build_traffic(&mut l, &p, &wgs84(), &set, &style).unwrap();
        (0..l.rects.x0.len())
            .filter(|&i| l.rects.layer[i] == LAYER_TRAIL)
            .count()
            + st.trail_dropped as usize
    };
    assert_eq!((dots(0), dots(3), dots(10)), (0, 3, 10));
    // Room for ten dots is part of the list's reservation whatever the start-up length.
    let room = TrafficStyle {
        trail_n: MAX_TRAIL_N,
        ..DEFAULT_STYLE
    };
    assert!(
        traffic_caps(1, &room).unwrap().rects >= traffic_caps(1, &DEFAULT_STYLE).unwrap().rects
    );
}

fn ctl_boxes(l: &DisplayList) -> Vec<oa_display::font::TextBounds> {
    (0..l.texts.x.len())
        .filter(|&i| l.texts.layer[i] == LAYER_CTL)
        .map(|i| ctl_text_bounds(l, i).unwrap())
        .collect()
}

fn meet(a: &oa_display::font::TextBounds, b: &oa_display::font::TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

fn assert_disjoint(boxes: &[oa_display::font::TextBounds]) {
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            assert!(!meet(a, b), "{a:?} meets {b:?}");
        }
    }
}

// REQ: OA-DSP-114
#[test]
fn readouts_of_one_pair_never_overprint() {
    let (a, b) = pair();
    let mut t = CtlTools::default();
    ctl_apply(
        &mut t,
        CtlCommand::Line(Anchor::Target(0xA1), Anchor::Target(0xB2)),
    )
    .unwrap();
    ctl_apply(&mut t, CtlCommand::Sep(0xA1, 0xB2)).unwrap();
    let (l, st) = frame(&set_of(&[a, b]), &t);
    let boxes = ctl_boxes(&l);
    assert_eq!(boxes.len(), 2);
    assert_disjoint(&boxes);
    assert_eq!(st.crowded, 0);
}

// REQ: OA-DSP-114
#[test]
fn four_lines_and_four_readouts_through_one_point_never_overlap() {
    // Eight targets and their mirror images about the origin: every line's midpoint is the origin.
    let mut ts = Vec::new();
    let mut t = CtlTools::default();
    for k in 0..4u32 {
        let az = 20.0 + 40.0 * f64::from(k);
        ts.push(target(0x100 + k, offset(ORD, az, 12.0), 3000, 0));
        ts.push(target(0x200 + k, offset(ORD, az + 180.0, 12.0), 3000, 0));
        ctl_apply(
            &mut t,
            CtlCommand::Line(Anchor::Target(0x100 + k), Anchor::Target(0x200 + k)),
        )
        .unwrap();
        ctl_apply(&mut t, CtlCommand::Sep(0x100 + k, 0x200 + k)).unwrap();
    }
    let (l, st) = frame(&set_of(&ts), &t);
    let boxes = ctl_boxes(&l);
    assert_eq!(boxes.len(), 8);
    assert_disjoint(&boxes);
    assert_eq!((st.lines, st.seps, st.crowded), (4, 4, 0));
}

// REQ: OA-DSP-114
#[test]
fn readouts_keep_clear_of_data_blocks_and_a_blocked_one_is_counted() {
    let (mut a, mut b) = pair();
    a.callsign = *b"AAL1\0\0\0\0";
    a.alt_ft = 31_000;
    b.callsign = *b"UAL2\0\0\0\0";
    b.alt_ft = 28_000;
    let set = set_of(&[a, b]);
    let mut t = CtlTools::default();
    ctl_apply(
        &mut t,
        CtlCommand::Line(Anchor::Target(0xA1), Anchor::Target(0xB2)),
    )
    .unwrap();
    ctl_apply(&mut t, CtlCommand::Sep(0xA1, 0xB2)).unwrap();
    let (l, st) = frame(&set, &t);
    assert_eq!(st.crowded, 0);
    let mine = ctl_boxes(&l);
    for i in 0..l.texts.x.len() {
        if l.texts.layer[i] != LAYER_CTL {
            let o = ctl_text_bounds(&l, i).unwrap();
            assert!(mine.iter().all(|m| !meet(m, &o)), "readout meets row {i}");
        }
    }
    // A text that covers every place a readout could go: drawn anyway, and counted.
    let p = proj();
    let mut caps = caps_add(&traffic_caps(2, &DEFAULT_STYLE).unwrap(), &ctl_caps()).unwrap();
    caps.texts += 1;
    caps.text_bytes += 300;
    let mut l = list_new(caps).unwrap();
    build_traffic(&mut l, &p, &wgs84(), &set, &DEFAULT_STYLE).unwrap();
    let mid = project(&p, offset(ORD, 90.0, 5.0).0, offset(ORD, 90.0, 5.0).1).unwrap();
    push_text(
        &mut l,
        (mid.0, mid.1 - 150 * 16),
        255,
        ALIGN_CENTRE,
        pal::TEXT,
        12,
        &"W".repeat(300),
    )
    .unwrap();
    let st = append_ctl_tools(&mut l, &p, &targets_columns(&set), &t).unwrap();
    assert_eq!(st.crowded, 2);
    assert_eq!(texts_on_layer(&l).len(), 2);
}
