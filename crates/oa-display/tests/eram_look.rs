//! The ERAM look's data blocks, field by field (OA-DSP-151), its palette in a drawn frame (OA-DSP-150), and the
//! product look drawn exactly as before (OA-DSP-150).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::eram::{palette_of, Look, ERAM_PALETTE};
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{projection_new, Projection};
use oa_display::raster::{frame_len, rasterize, rasterize_in, render, render_in, FrameSpec};
use oa_display::traffic::*;

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 400, 300, 0).unwrap()
}

fn callsign(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

fn target(name: &str, alt: i32, flags: u16) -> Target {
    Target {
        lat_e7: ORD.0,
        lon_e7: ORD.1,
        track_ddeg: NO_U16,
        gs_dkt: 4_862,
        alt_ft: alt,
        addr: 0xA1B2C3,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: callsign(name),
        flags,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

const PLAIN: TrafficStyle = TrafficStyle {
    unknown_mark: false,
    ..DEFAULT_STYLE
};

fn draw(
    t: Target,
    owner: Ownership,
    look: Look,
    dest: Option<&str>,
    assigned: Option<AssignedAltitude>,
) -> (DisplayList, Vec<String>) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let own = [BlockOwnership {
        address: t.addr,
        owner,
    }];
    let dests: Vec<BlockDestination> = dest
        .map(|d| {
            let mut text = [0u8; 4];
            for (to, from) in text.iter_mut().zip(d.bytes()) {
                *to = from;
            }
            BlockDestination {
                address: t.addr,
                text,
            }
        })
        .into_iter()
        .collect();
    let assigned: Vec<AssignedAltitude> = assigned.into_iter().collect();
    let mut spans = block_spans_new(1);
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            ownership: &own,
            look,
            destinations: &dests,
            assigned: &assigned,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let texts = (0..l.texts.x.len())
        .map(|n| {
            let s = l.texts.start[n] as usize;
            l.text[s..s + l.texts.len[n] as usize].to_owned()
        })
        .collect();
    (l, texts)
}

// The full block is four lines: callsign; altitude; CID and speed; destination (NTSB ERA20LA315 Figure 4).
// REQ: OA-DSP-151
#[test]
fn the_full_block_is_four_lines_callsign_altitude_cid_with_speed_and_destination() {
    let (_, t) = draw(
        target("N4889R", 11_000, 0),
        Ownership::Owned,
        Look::Eram,
        Some("KCTY"),
        None,
    );
    let cid = String::from_utf8(cid_of(0xA1B2C3).to_vec()).unwrap();
    assert_eq!(t, ["N4889R", "110", &format!("{cid} 486"), "KCTY"]);
}

// The assigned altitude field drops one leading zero (`90C`), the limited block keeps three digits (`059`).
// REQ: OA-DSP-151
#[test]
fn the_altitude_field_of_a_full_block_reads_as_the_photographs_do() {
    let at = |alt, assigned_ft| {
        draw(
            target("N4889R", alt, 0),
            Ownership::Owned,
            Look::Eram,
            None,
            Some(AssignedAltitude {
                address: 0xA1B2C3,
                assigned_ft,
                interim_ft: None,
            }),
        )
        .1[1]
            .clone()
    };
    assert_eq!(at(9_000, 9_000), "90C");
    assert_eq!(at(16_000, 16_000), "160C");
    // Still climbing to it: the assigned altitude, the arrow and the reported one.
    assert_eq!(at(12_000, 16_000), "160\u{2191}120");
}

// The limited block is two lines: callsign and the three digit Mode C altitude, no arrow (TC-12/62 p.13).
// REQ: OA-DSP-151
#[test]
fn the_limited_block_is_two_lines_callsign_and_altitude() {
    let mut t = target("N715CC", 5_900, 0);
    t.vrate_fpm = 1_500;
    let (_, texts) = draw(t, Ownership::NotOwned, Look::Eram, Some("KCTY"), None);
    assert_eq!(texts, ["N715CC", "059"]);
    // The same aircraft in the product look keeps its arrow.
    let (_, product) = draw(t, Ownership::NotOwned, Look::Product, Some("KCTY"), None);
    assert_eq!(product[1], "059\u{2191}");
}

// A coasting track says CST in place of the ground speed (ERA20LA315 Figure 7), and only there.
// REQ: OA-DSP-151
#[test]
fn a_coasting_full_block_says_cst_for_the_speed_and_nowhere_else() {
    let (_, t) = draw(
        target("N4889R", 3_000, T_COAST),
        Ownership::Owned,
        Look::Eram,
        Some("KCTY"),
        None,
    );
    let cid = String::from_utf8(cid_of(0xA1B2C3).to_vec()).unwrap();
    assert_eq!(t, ["N4889R", "30", &format!("{cid} CST"), "KCTY"]);
}

// A destination that is not known leaves no fourth line (ours).
// REQ: OA-DSP-151
#[test]
fn a_block_with_no_destination_has_three_lines() {
    let (_, t) = draw(
        target("N4889R", 11_000, 0),
        Ownership::Owned,
        Look::Eram,
        None,
        None,
    );
    assert_eq!(t.len(), 3);
}

// REQ: OA-DSP-151
#[test]
fn a_mode_a_code_conflict_is_still_shown_on_the_block() {
    let mut t = target("N4889R", 11_000, 0);
    t.ident_state = IDENT_CONFLICT;
    let (_, texts) = draw(t, Ownership::Owned, Look::Eram, Some("KCTY"), None);
    assert_eq!(texts.last().unwrap(), "MODE A CONFLICT");
    assert_eq!(texts.len(), 5);
}

// The scope font's zero is slashed, as the photographs' are (ERA20LA315 Figure 4): the glyph has the slash stroke.
// REQ: OA-DSP-151
#[test]
fn the_scope_zero_is_slashed() {
    let zero = oa_display::font::GLYPHS
        .iter()
        .find(|g| g.ch == '0')
        .unwrap();
    assert!(zero.strokes.contains(&[1, 5, 3, 1]));
    let oh = oa_display::font::GLYPHS
        .iter()
        .find(|g| g.ch == 'O')
        .unwrap();
    assert!(!oh.strokes.contains(&[1, 5, 3, 1]));
}

fn frame(look: Look, with: bool) -> Vec<u8> {
    let spec = FrameSpec {
        width: 400,
        height: 300,
        stride: 1600,
    };
    let (l, _) = draw(
        target("N4889R", 11_000, 0),
        Ownership::Owned,
        look,
        Some("KCTY"),
        None,
    );
    let mut buf = vec![0u8; frame_len(&spec)];
    if with {
        rasterize_in(&l, &spec, &mut buf, palette_of(look)).unwrap();
    } else {
        rasterize(&l, &spec, &mut buf).unwrap();
    }
    buf
}

// The product look in the table-taking raster is the same pixels, and the digests agree.
// REQ: OA-DSP-150
#[test]
fn the_product_table_draws_the_same_pixels_as_the_plain_raster() {
    assert_eq!(frame(Look::Product, true), frame(Look::Product, false));
    let spec = FrameSpec {
        width: 400,
        height: 300,
        stride: 1600,
    };
    let (l, _) = draw(
        target("N4889R", 11_000, 0),
        Ownership::Owned,
        Look::Product,
        None,
        None,
    );
    let mut a = vec![0u8; frame_len(&spec)];
    let mut b = vec![0u8; frame_len(&spec)];
    assert_eq!(
        render(&l, &spec, &mut a).unwrap(),
        render_in(&l, &spec, &mut b, palette_of(Look::Product)).unwrap()
    );
}

// The ERAM frame has the ERAM ground and the bright data colour in its pixels, and the owned block is bright.
// REQ: OA-DSP-150
#[test]
fn the_eram_frame_is_drawn_in_the_eram_colours() {
    let buf = frame(Look::Eram, true);
    let px = |c: u32| u32::to_le_bytes(c);
    let bg = px(ERAM_PALETTE[usize::from(pal::BACKGROUND)]);
    let bright = px(ERAM_PALETTE[usize::from(pal::TEXT)]);
    assert_eq!(&buf[..4], &bg);
    assert!(buf.chunks_exact(4).any(|p| p == bright));
    // Nothing is in a product colour.
    let product = px(pal::PALETTE[usize::from(pal::TEXT)]);
    assert!(!buf.chunks_exact(4).any(|p| p == product));
}

/// One block drawn with the given marks, as `(text, x, y)` in sixteenths of a pixel, in the order it was drawn.
fn rows_of(t: Target, style: &TrafficStyle, marks: BlockMarks<'_>) -> Vec<(String, i32, i32)> {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut l = list_new(traffic_caps(1, style).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        style,
        &mut spans,
        &marks,
    )
    .unwrap();
    (0..l.texts.x.len())
        .map(|n| {
            let s = l.texts.start[n] as usize;
            (
                l.text[s..s + l.texts.len[n] as usize].to_owned(),
                l.texts.x[n],
                l.texts.y[n],
            )
        })
        .collect()
}

fn owned(t: &Target) -> [BlockOwnership; 1] {
    [BlockOwnership {
        address: t.addr,
        owner: Ownership::Owned,
    }]
}

// The reacquired tag is on a full block of a track the position owns and not on a limited one (ours).
// REQ: OA-DSP-151
#[test]
fn the_reacquired_tag_is_on_an_owned_block_only() {
    let mut t = target("N4889R", 11_000, 0);
    t.reacq_age_s = 3;
    let own = owned(&t);
    let rows = rows_of(
        t,
        &PLAIN,
        BlockMarks {
            ownership: &own,
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    let texts: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(&texts[..3], ["N4889R", "110", "REACQ"], "{texts:?}");
    let other = [BlockOwnership {
        address: t.addr,
        owner: Ownership::NotOwned,
    }];
    let rows = rows_of(
        t,
        &PLAIN,
        BlockMarks {
            ownership: &other,
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    assert_eq!(
        rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["N4889R", "110"]
    );
}

// A pending point-out is the `PO` tag after the doubt tags, with one space between (ours).
// REQ: OA-DSP-151
#[test]
fn a_point_out_follows_the_doubt_tags_after_one_space() {
    let point = [BlockPointOut { address: 0xA1B2C3 }];
    let mut t = target("N4889R", 11_000, 0);
    let own = owned(&t);
    let alone = rows_of(
        t,
        &PLAIN,
        BlockMarks {
            ownership: &own,
            pointouts: &point,
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    assert_eq!(alone[2].0, "PO");
    t.flags = T_UNCERTAIN;
    let with = rows_of(
        t,
        &PLAIN,
        BlockMarks {
            ownership: &own,
            pointouts: &point,
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    assert_eq!(with[2].0, "UNC R95? PO");
}

// A block of a track with no ownership entry carries the unknown-owner mark on its callsign line when it is full and
// on its altitude line when it is not (ours).
// REQ: OA-DSP-151
#[test]
fn the_unknown_owner_mark_is_on_the_callsign_of_a_full_block_and_the_altitude_of_a_short_one() {
    let t = target("N4889R", 11_000, 0);
    let full = rows_of(
        t,
        &DEFAULT_STYLE,
        BlockMarks {
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    assert_eq!(full[0].0, "N4889R*");
    assert!(!full[1].0.ends_with('*'), "{:?}", full[1]);
    let policy = [TrafficBlockPolicy {
        address: t.addr,
        detail: TrafficBlockDetail::AltitudeOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let short = rows_of(
        t,
        &DEFAULT_STYLE,
        BlockMarks {
            policy: Some(&policy),
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    assert_eq!(short[0].0, "110*", "{short:?}");
}

// An alert tag stands one row above the block, in the ERAM look as in the product's (ours).
// REQ: OA-DSP-151
#[test]
fn an_alert_tag_stands_one_row_above_the_block() {
    let t = target("N4889R", 11_000, 0);
    let own = owned(&t);
    let alerts = [BlockAlertMark {
        address: t.addr,
        conflict: AlertState::Acknowledged,
        terrain: AlertState::None,
        altitude: AlertState::None,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let rows = rows_of(
        t,
        &PLAIN,
        BlockMarks {
            ownership: &own,
            alerts: &alerts,
            look: Look::Eram,
            ..BlockMarks::default()
        },
    );
    let at = |text: &str| rows.iter().find(|r| r.0 == text).unwrap();
    let (tag, call, alt) = (at("CA"), at("N4889R"), at("110"));
    assert_eq!(tag.1, call.1);
    assert!(tag.2 < call.2);
    assert_eq!(call.2 - tag.2, alt.2 - call.2);
}

// The look, the alerts and the destinations of the one-call form reach the blocks (OA-DSP-150, OA-DSP-151).
// REQ: OA-DSP-151
#[test]
fn the_looked_build_passes_the_look_the_alerts_and_the_destinations_to_the_blocks() {
    let t = target("N4889R", 11_000, 0);
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let own = owned(&t);
    let alerts = [BlockAlertMark {
        address: t.addr,
        conflict: AlertState::Acknowledged,
        terrain: AlertState::None,
        altitude: AlertState::None,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let dests = [BlockDestination {
        address: t.addr,
        text: *b"KCTY",
    }];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    build_traffic_looked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        LookedBlocks {
            ownership: &own,
            alerts: &alerts,
            look: Look::Eram,
            destinations: &dests,
            notice_px: None,
        },
    )
    .unwrap();
    let texts: Vec<String> = (0..l.texts.x.len())
        .map(|n| {
            let s = l.texts.start[n] as usize;
            l.text[s..s + l.texts.len[n] as usize].to_owned()
        })
        .collect();
    assert_eq!(texts[0], "CA");
    assert_eq!(texts[1], "N4889R");
    assert_eq!(texts[2], "110");
    assert_eq!(texts.last().unwrap(), "KCTY");
}
