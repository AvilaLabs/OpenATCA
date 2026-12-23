//! Position profile, brightness and the unknown-ownership mark (tracker row w4-23). Every
//! boundary is asserted at the value on each side of it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::palette::{self as pal, PALETTE, PALETTE_LEN};
use oa_display::profile::*;
use oa_display::project::{projection_new, Projection};
use oa_display::raster::{frame_len, rasterize, FrameSpec};
use oa_display::traffic::*;

/// The default style with the unknown-ownership mark on.
const BASE_STYLE: TrafficStyle = TrafficStyle {
    unknown_mark: true,
    ..oa_display::traffic::DEFAULT_STYLE
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn arcmin(px: u32, pitch_um: u16, dist_mm: u16) -> f64 {
    let h = f64::from(px) * f64::from(pitch_um) / 1000.0;
    2.0 * (h / (2.0 * f64::from(dist_mm))).atan().to_degrees() * 60.0
}

fn prof(p: u16, d: u16) -> PositionProfile {
    profile_new(p, d).unwrap()
}

// ---- Profile ---------------------------------------------------------------------------------

#[test]
fn a_profile_is_refused_one_step_outside_each_bound_and_kept_on_it() {
    assert_eq!(
        profile_new(PITCH_UM_MIN - 1, 600),
        Err(ProfileError::PitchOutOfRange(49))
    );
    assert_eq!(
        profile_new(PITCH_UM_MAX + 1, 600),
        Err(ProfileError::PitchOutOfRange(1001))
    );
    assert_eq!(
        profile_new(250, DISTANCE_MM_MIN - 1),
        Err(ProfileError::DistanceOutOfRange(299))
    );
    assert_eq!(
        profile_new(250, DISTANCE_MM_MAX + 1),
        Err(ProfileError::DistanceOutOfRange(2001))
    );
    assert_eq!((PITCH_UM_MIN, PITCH_UM_MAX), (50, 1000));
    assert_eq!((DISTANCE_MM_MIN, DISTANCE_MM_MAX), (300, 2000));
    for (p, d) in [(50, 300), (1000, 2000), (50, 2000), (1000, 300)] {
        let x = profile_new(p, d).unwrap();
        assert_eq!((profile_pitch_um(&x), profile_distance_mm(&x)), (p, d));
    }
}

#[test]
fn the_required_size_is_the_exact_ceiling_at_each_class() {
    use TextClass::*;
    // 500 mm x 7000 ppm = 3500 um: exactly 10 px at 350 um, 11 px just below, 10 just above.
    assert_eq!(required_px(&prof(350, 500), ReadQuickly), 10);
    assert_eq!(required_px(&prof(349, 500), ReadQuickly), 11);
    assert_eq!(required_px(&prof(351, 500), ReadQuickly), 10);
    // 500 mm x 4700 ppm = 2350 um: exactly 5 px at 470 um.
    assert_eq!(required_px(&prof(470, 500), Other), 5);
    assert_eq!(required_px(&prof(469, 500), Other), 6);
    assert_eq!(required_px(&prof(471, 500), Other), 5);
    // The case of the measurement: 250 um at 600 mm.
    assert_eq!(required_px(&prof(250, 600), ReadQuickly), 17);
    assert_eq!(required_px(&prof(250, 600), Other), 12);
    assert_eq!((QUICK_PPM, OTHER_PPM), (7000, 4700));
}

#[test]
fn over_the_whole_range_the_size_meets_its_angle_and_one_pixel_less_does_not() {
    for p in (50u16..=1000).step_by(25) {
        for d in (300u16..=2000).step_by(100) {
            let x = prof(p, d);
            for (class, min) in [(TextClass::ReadQuickly, 24.0), (TextClass::Other, 16.0)] {
                let n = required_px(&x, class);
                assert!(arcmin(n, p, d) >= min, "{p} um {d} mm {class:?}: {n} px");
                if n > 1 {
                    assert!(
                        arcmin(n - 1, p, d) < min + 0.3,
                        "{p} um {d} mm {class:?}: {} px is already well above",
                        n - 1
                    );
                }
            }
        }
    }
}

#[test]
fn the_default_profile_keeps_every_size_the_scope_draws_today() {
    assert_eq!(
        (
            profile_pitch_um(&DEFAULT_PROFILE),
            profile_distance_mm(&DEFAULT_PROFILE)
        ),
        (350, 500)
    );
    assert_eq!(required_px(&DEFAULT_PROFILE, TextClass::ReadQuickly), 10);
    assert_eq!(required_px(&DEFAULT_PROFILE, TextClass::Other), 7);
    // Read quickly: data blocks and alert tags (10), banners and the CA status (12), the
    // surveillance-lost word (24). Other: the status strip (7, 8), map labels (9, 12), status
    // area and ownership lines (10).
    for base in [10u8, 12, 24] {
        assert_eq!(
            text_px(&DEFAULT_PROFILE, TextClass::ReadQuickly, base),
            Ok(base)
        );
    }
    for base in [7u8, 8, 9, 10, 12] {
        assert_eq!(text_px(&DEFAULT_PROFILE, TextClass::Other, base), Ok(base));
    }
    // 7 px is 16.8 arc minutes and 10 px is 24.07 at the default.
    assert!(arcmin(7, 350, 500) >= 16.0 && arcmin(10, 350, 500) >= 24.0);
    assert_eq!(block_style(&DEFAULT_PROFILE, BASE_STYLE), Ok(BASE_STYLE));
}

// Derivation: 10 px at 350 um and 500 mm is 3,500 um, which is 7,000 parts per million of the
// distance, 24.06 arc minutes (3,437.7 minutes to the radian), so 241 tenths rounded; 7 px is 2,450 um, 4,900
// ppm, 16.84 minutes, so 168 tenths. The arc tangent gives the same to under a tenth of a tenth at
// these sizes, which the loop asserts at several profiles.
// REQ: OA-DIF-030
#[test]
fn the_angle_of_a_size_in_tenths_of_a_minute_is_the_arc_tangent_to_a_tenth() {
    let p = prof(350, 500);
    assert_eq!(angle_tenths(&p, 10), 241);
    assert_eq!(angle_tenths(&p, 7), 168);
    assert_eq!(angle_tenths(&p, 0), 0);
    for (pitch, dist) in [
        (250u16, 600u16),
        (350, 500),
        (150, 900),
        (500, 1200),
        (50, 300),
    ] {
        let p = prof(pitch, dist);
        for px in 5..=30u8 {
            let want = arcmin(u32::from(px), pitch, dist) * 10.0;
            let got = f64::from(angle_tenths(&p, px));
            assert!(
                (got - want).abs() <= 0.6,
                "{pitch} {dist} {px}: {got} {want}"
            );
        }
    }
    // The largest a profile and a byte give, 255 px of 1,000 um at 300 mm (850,000 ppm), fits the field.
    assert_eq!(angle_tenths(&prof(1000, 300), 255), 29_220);
}

// Derivation: every style is given 20 px and one is lowered at a time; the class of the style
// then holds the lowered size as its smallest and the other class holds 20, so each of the twenty
// styles is in the class `text_sizes` holds it to (eight read quickly, twelve other).
// REQ: OA-DIF-030
#[test]
fn the_smallest_size_of_a_class_is_the_smallest_of_the_styles_held_to_it() {
    let t = TEXT_SIZES_TODAY;
    // The safety row of the status strip was 8 px, 5,600 ppm at the default profile's 500 mm, 19.3
    // minutes against 24; it is 10 px now (OA-DIF-030), so every style meets its class there.
    assert_eq!(t.smallest(TextClass::ReadQuickly), 10);
    assert_eq!(t.smallest(TextClass::Other), 7);
    let d = DEFAULT_PROFILE;
    assert_eq!(angle_tenths(&d, 8), 193);
    assert!(
        u32::from(t.smallest(TextClass::ReadQuickly)) >= required_px(&d, TextClass::ReadQuickly)
    );
    assert!(u32::from(t.smallest(TextClass::Other)) >= required_px(&d, TextClass::Other));
    // Raising one style of a class over the rest moves nothing; lowering it moves its class only.
    let lowered = |edit: &dyn Fn(&mut TextSizes)| {
        let mut x = TextSizes {
            block: 20,
            traffic_notice: 20,
            banner: 20,
            safety_label: 20,
            note: 20,
            strip_note: 20,
            surveillance_lost: 20,
            ca_status: 20,
            map_label: 20,
            legend: 20,
            hidden_legend: 20,
            ownership: 20,
            status_area: 20,
            strip_mode: 20,
            strip_alert: 20,
            strip_safety: 20,
            strip_notice: 20,
            alert_list: 20,
            pair_label: 20,
            coast_list: 20,
        };
        edit(&mut x);
        (
            x.smallest(TextClass::ReadQuickly),
            x.smallest(TextClass::Other),
        )
    };
    assert_eq!(lowered(&|_| {}), (20, 20));
    assert_eq!(lowered(&|x| x.block = 3), (3, 20));
    assert_eq!(lowered(&|x| x.banner = 4), (4, 20));
    assert_eq!(lowered(&|x| x.surveillance_lost = 5), (5, 20));
    assert_eq!(lowered(&|x| x.ca_status = 6), (6, 20));
    assert_eq!(lowered(&|x| x.strip_safety = 7), (7, 20));
    assert_eq!(lowered(&|x| x.alert_list = 8), (8, 20));
    assert_eq!(lowered(&|x| x.pair_label = 9), (9, 20));
    assert_eq!(lowered(&|x| x.coast_list = 10), (10, 20));
    assert_eq!(lowered(&|x| x.traffic_notice = 3), (20, 3));
    assert_eq!(lowered(&|x| x.safety_label = 4), (20, 4));
    assert_eq!(lowered(&|x| x.note = 5), (20, 5));
    assert_eq!(lowered(&|x| x.strip_note = 6), (20, 6));
    assert_eq!(lowered(&|x| x.map_label = 7), (20, 7));
    assert_eq!(lowered(&|x| x.legend = 8), (20, 8));
    assert_eq!(lowered(&|x| x.hidden_legend = 9), (20, 9));
    assert_eq!(lowered(&|x| x.ownership = 10), (20, 10));
    assert_eq!(lowered(&|x| x.status_area = 11), (20, 11));
    assert_eq!(lowered(&|x| x.strip_mode = 12), (20, 12));
    assert_eq!(lowered(&|x| x.strip_alert = 13), (20, 13));
    assert_eq!(lowered(&|x| x.strip_notice = 14), (20, 14));
}

#[test]
fn a_size_is_raised_to_the_need_never_lowered_and_refused_above_255() {
    let x = prof(250, 600);
    assert_eq!(text_px(&x, TextClass::ReadQuickly, 10), Ok(17));
    assert_eq!(text_px(&x, TextClass::ReadQuickly, 16), Ok(17));
    assert_eq!(text_px(&x, TextClass::ReadQuickly, 17), Ok(17));
    assert_eq!(text_px(&x, TextClass::ReadQuickly, 18), Ok(18));
    assert_eq!(text_px(&x, TextClass::Other, 10), Ok(12));
    assert_eq!(text_px(&x, TextClass::Other, 12), Ok(12));
    // 2000 mm at 55 um needs 255 px; at 54 um, 260; 1828 mm at 50 um needs 256.
    assert_eq!(
        text_px(&prof(55, 2000), TextClass::ReadQuickly, 10),
        Ok(255)
    );
    assert_eq!(
        text_px(&prof(54, 2000), TextClass::ReadQuickly, 10),
        Err(ProfileError::TextTooLarge { needed_px: 260 })
    );
    assert_eq!(
        text_px(&prof(50, 1828), TextClass::ReadQuickly, 10),
        Err(ProfileError::TextTooLarge { needed_px: 256 })
    );
}

#[test]
fn the_block_style_takes_the_profile_size_up_to_100_and_is_refused_above() {
    let s = block_style(&prof(250, 600), BASE_STYLE).unwrap();
    assert_eq!(s.block_px, 17);
    assert_eq!(
        TrafficStyle {
            block_px: 17,
            ..BASE_STYLE
        },
        s
    );
    // 1000 mm at 70 um is exactly 100 px; at 69 um, 102.
    assert_eq!(
        block_style(&prof(70, 1000), BASE_STYLE).unwrap().block_px,
        100
    );
    assert_eq!(
        block_style(&prof(69, 1000), BASE_STYLE),
        Err(ProfileError::TextTooLarge { needed_px: 102 })
    );
    assert_eq!(MAX_BLOCK_PX, 100);
}

#[test]
fn the_traffic_style_accepts_block_sizes_1_to_100_only() {
    for (px, ok) in [
        (0u8, false),
        (1, true),
        (100, true),
        (101, false),
        (255, false),
    ] {
        let st = TrafficStyle {
            block_px: px,
            ..BASE_STYLE
        };
        assert_eq!(traffic_caps(4, &st).is_ok(), ok, "block_px {px}");
    }
    let c = traffic_caps(1, &BASE_STYLE).unwrap();
    assert_eq!(c.text_bytes, 223 + 2 * 96);
}

#[test]
fn a_larger_block_is_placed_and_spaced_in_proportion() {
    // At 10 px the box is the old 60 by 60, and it grows with the text.
    for dir in [LeaderDir::N, LeaderDir::E, LeaderDir::W, LeaderDir::SW] {
        assert_eq!(block_box_px(dir, 1, 10), block_box(dir, 1));
    }
    let b = block_box_px(LeaderDir::E, 1, 17);
    assert_eq!((b[2] - b[0], b[3] - b[1]), (102, 102));
    let b = block_box_px(LeaderDir::W, 1, 20);
    assert_eq!((b[2] - b[0], b[3] - b[1]), (120, 120));
    let b = block_box_px(LeaderDir::N, 1, 17);
    assert_eq!((b[2] - b[0], b[3] - b[1]), (102, 102));
    assert_eq!(b[3], block_box_px(LeaderDir::N, 1, 17)[3]);
    // E leader: the block's top is half the box above the leader end.
    assert_eq!(
        block_box_px(LeaderDir::E, 1, 10)[1],
        block_box(LeaderDir::E, 1)[1]
    );
    assert_eq!(
        block_box_px(LeaderDir::E, 1, 20)[1],
        block_box_px(LeaderDir::E, 1, 10)[1] - 30
    );
}

// ---- Blocks drawn ----------------------------------------------------------------------------

fn id8(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

fn plain(lat: i32, lon: i32, addr: u32, name: &str) -> Target {
    Target {
        lat_e7: lat,
        lon_e7: lon,
        track_ddeg: 900,
        gs_dkt: 4860,
        alt_ft: 35_000,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: id8(name),
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 104).unwrap()
}

type Rows = Vec<(i32, i32, u8, u8, String)>;

/// Three targets, owned (1), not owned (2) and with no entry (3): the text rows (x, y, size,
/// colour, text) of each block.
fn draw3(st: &TrafficStyle, policy: Option<&[TrafficBlockPolicy]>) -> [Rows; 3] {
    let mut set = targets_new(3).unwrap();
    for (k, name) in ["DAL56", "UAL12", "SWA99"].into_iter().enumerate() {
        let off = i32::try_from(k).unwrap() * 600_000;
        let t = plain(ORD.0 + off, ORD.1 + off, 1 + k as u32, name);
        targets_push(&mut set, &t).unwrap();
    }
    let ownership = [
        BlockOwnership {
            address: 1,
            owner: Ownership::Owned,
        },
        BlockOwnership {
            address: 2,
            owner: Ownership::NotOwned,
        },
    ];
    let marks = BlockMarks {
        ownership: &ownership,
        policy,
        ..BlockMarks::default()
    };
    let mut l = list_new(traffic_caps(3, st).unwrap()).unwrap();
    let mut spans = block_spans_new(3);
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        st,
        &mut spans,
        &marks,
    )
    .unwrap();
    [0, 1, 2].map(|k| {
        let (first, n) = block_span(&spans, k).unwrap();
        (first..first + n)
            .map(|i| {
                let (s, len) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
                (
                    l.texts.x[i],
                    l.texts.y[i],
                    l.texts.size[i],
                    l.texts.colour[i],
                    l.text[s..s + len].to_string(),
                )
            })
            .collect()
    })
}

#[test]
fn only_a_block_of_unknown_ownership_carries_the_mark_after_its_callsign() {
    let b = draw3(&BASE_STYLE, None);
    assert_eq!(UNKNOWN_OWNER_MARK, b'*');
    assert_eq!(b[0][0].4, "DAL56");
    assert_eq!(b[1][0].4, "UAL12");
    assert_eq!(b[2][0].4, "SWA99*");
    // No other row of any block carries it.
    for (k, rows) in b.iter().enumerate() {
        for (i, r) in rows.iter().enumerate() {
            assert_eq!(r.4.contains('*'), k == 2 && i == 0, "block {k} row {i}");
        }
    }
    // Not colour alone: owned is white, the others green, and the unknown one differs from the
    // not-owned one in its text.
    assert_eq!(b[0][0].3, pal::TEXT);
    assert_eq!((b[1][0].3, b[2][0].3), (pal::TARGET, pal::TARGET));
    assert_ne!(b[1][0].4, b[2][0].4);
    // The not-owned block is limited, the unknown one full.
    assert!(b[1].len() < b[2].len());
}

#[test]
fn hiding_the_mark_changes_nothing_but_that_one_character() {
    let hidden = TrafficStyle {
        unknown_mark: false,
        ..BASE_STYLE
    };
    let (on, off) = (draw3(&BASE_STYLE, None), draw3(&hidden, None));
    for k in 0..3 {
        assert_eq!(on[k].len(), off[k].len());
        for (a, b) in on[k].iter().zip(&off[k]) {
            assert_eq!((a.0, a.1, a.2, a.3), (b.0, b.1, b.2, b.3));
            let stripped = if k == 2 && a.4.ends_with('*') && a.4 != b.4 {
                a.4.trim_end_matches('*').to_string()
            } else {
                a.4.clone()
            };
            assert_eq!(stripped, b.4);
        }
    }
    assert_eq!(off[2][0].4, "SWA99");
    assert_eq!(on[2][0].4, "SWA99*");
    assert_eq!(
        (on[0].clone(), on[1].clone()),
        (off[0].clone(), off[1].clone())
    );
}

#[test]
fn an_altitude_only_block_carries_the_mark_on_its_altitude_line() {
    let pol = |detail| {
        [1u32, 2, 3].map(|address| TrafficBlockPolicy {
            address,
            detail: if address == 3 {
                detail
            } else {
                TrafficBlockDetail::Full
            },
            flight_callsign: (address != 3).then(|| id8("XYZ")),
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        })
    };
    let alt = draw3(&BASE_STYLE, Some(&pol(TrafficBlockDetail::AltitudeOnly)));
    assert_eq!(alt[2].len(), 1);
    assert!(alt[2][0].4.ends_with('*'), "{:?}", alt[2][0].4);
    assert_eq!(alt[2][0].4.matches('*').count(), 1);
    let hidden = TrafficStyle {
        unknown_mark: false,
        ..BASE_STYLE
    };
    let alt_off = draw3(&hidden, Some(&pol(TrafficBlockDetail::AltitudeOnly)));
    assert_eq!(alt[2][0].4.trim_end_matches('*'), alt_off[2][0].4);
}

#[test]
fn block_text_and_pitch_follow_the_style_size() {
    for (px, pitch) in [(10u8, 14i32), (17, 23), (20, 28), (1, 1)] {
        let st = TrafficStyle {
            block_px: px,
            ..BASE_STYLE
        };
        let b = draw3(&st, None);
        for rows in &b {
            assert!(rows.iter().all(|r| r.2 == px), "px {px}");
        }
        assert_eq!(b[0][1].1 - b[0][0].1, pitch * 16, "pitch at {px}");
        assert_eq!(b[2][2].1 - b[2][1].1, pitch * 16, "pitch at {px}");
    }
}

// ---- Brightness ------------------------------------------------------------------------------

fn lin(v: u32) -> f64 {
    let v = f64::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn lum(c: u32) -> f64 {
    0.2126 * lin((c >> 16) & 255) + 0.7152 * lin((c >> 8) & 255) + 0.0722 * lin(c & 255)
}

fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (lum(a), lum(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// The safety text: alert (banners, CA and LA tags, SURV FAILED), text and dim text (status and
/// notice lines) and the data block's colour.
const SAFETY: [(&str, u8); 4] = [
    ("alert", pal::ALERT),
    ("text", pal::TEXT),
    ("dim text", pal::DIM_TEXT),
    ("target", pal::TARGET),
];

#[test]
fn brightness_exists_in_steps_of_5_from_the_floor_to_100() {
    assert_eq!((BRIGHTNESS_FLOOR, BRIGHTNESS_STEP), (70, 5));
    for p in 0u8..=255 {
        let r = brightness_new(p);
        if p < 70 {
            assert_eq!(r, Err(BrightnessError::BelowFloor(p)), "{p}");
        } else if p > 100 {
            assert_eq!(r, Err(BrightnessError::AboveFull(p)), "{p}");
        } else if p % 5 != 0 {
            assert_eq!(r, Err(BrightnessError::NotAStep(p)), "{p}");
        } else {
            assert_eq!(brightness_percent(r.unwrap()), p, "{p}");
        }
    }
    assert_eq!(brightness_percent(BRIGHTNESS_FULL), 100);
}

#[test]
fn at_every_step_every_safety_text_keeps_3_to_1_and_below_the_floor_one_does_not() {
    for p in (70u8..=100).step_by(5) {
        let pal = dimmed_palette(brightness_new(p).unwrap());
        for (name, i) in SAFETY {
            let c = contrast(pal[usize::from(i)], pal[0]);
            assert!(c >= 3.0, "{name} at {p} percent has {c:.2}:1");
        }
    }
    // One step below the floor the dim text has fallen under 3:1: the floor is the lowest safe step.
    let bg = dim_colour(PALETTE[0], 65);
    let worst = SAFETY
        .iter()
        .map(|&(_, i)| contrast(dim_colour(PALETTE[usize::from(i)], 65), bg))
        .fold(f64::MAX, f64::min);
    assert!(worst < 3.0, "at 65 percent the weakest has {worst:.2}:1");
}

#[test]
fn dimming_scales_each_channel_and_rounds_down() {
    assert_eq!(dim_colour(0x00FF_5A4F, 70), 0x00B2_3F37);
    assert_eq!(dim_colour(0x00FF_5A4F, 75), 0x00BF_433B);
    assert_eq!(dim_colour(0x00FF_FFFF, 100), 0x00FF_FFFF);
    assert_eq!(dim_colour(0x0001_0203, 70), 0x0000_0102);
    assert_eq!(dim_colour(0x0000_0000, 70), 0);
    // The unused byte stays zero and no channel leaks into its neighbour.
    assert_eq!(dim_colour(0x00FF_0000, 70), 0x00B2_0000);
    assert_eq!(dim_colour(0x0000_FF00, 70), 0x0000_B200);
    assert_eq!(dim_colour(0x0000_00FF, 70), 0x0000_00B2);
    let full = dimmed_palette(BRIGHTNESS_FULL);
    assert_eq!(full, PALETTE);
    let d = dimmed_palette(brightness_new(80).unwrap());
    for i in 0..PALETTE_LEN {
        assert_eq!(d[i], dim_colour(PALETTE[i], 80));
    }
}

fn frame(l: &DisplayList, spec: &FrameSpec) -> Vec<u8> {
    let mut buf = vec![0xABu8; frame_len(spec)];
    rasterize(l, spec, &mut buf).unwrap();
    buf
}

fn small_list() -> DisplayList {
    let mut l = list_new(ListCaps {
        lines: 8,
        rects: 8,
        circles: 2,
        polylines: 2,
        poly_vertices: 8,
        texts: 4,
        text_bytes: 64,
    })
    .unwrap();
    push_text(
        &mut l,
        (4 * 16, 4 * 16),
        10,
        ALIGN_LEFT,
        pal::ALERT,
        1,
        "CA 12",
    )
    .unwrap();
    push_text(
        &mut l,
        (4 * 16, 20 * 16),
        7,
        ALIGN_LEFT,
        pal::DIM_TEXT,
        1,
        "ST",
    )
    .unwrap();
    push_rect(
        &mut l,
        (50 * 16, 4 * 16),
        (60 * 16, 14 * 16),
        pal::TARGET,
        0,
    )
    .unwrap();
    l
}

#[test]
fn brightness_is_applied_to_every_visible_pixel_and_never_to_the_padding() {
    let spec = FrameSpec {
        width: 64,
        height: 32,
        stride: 64 * 4 + 8,
    };
    let l = small_list();
    let base = frame(&l, &spec);
    // Full brightness: the same bytes, padding included.
    let mut full = base.clone();
    apply_brightness(&spec, &mut full, BRIGHTNESS_FULL).unwrap();
    assert_eq!(full, base);
    for p in [70u8, 85, 95] {
        let b = brightness_new(p).unwrap();
        let mut f = base.clone();
        apply_brightness(&spec, &mut f, b).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for y in 0..spec.height as usize {
            let row = y * spec.stride as usize;
            for x in 0..spec.width as usize {
                let o = row + x * 4;
                let was = u32::from_le_bytes(base[o..o + 4].try_into().unwrap());
                let now = u32::from_le_bytes(f[o..o + 4].try_into().unwrap());
                assert_eq!(now, dim_colour(was, p), "pixel ({x},{y}) at {p}");
                seen.insert(was);
            }
            // The eight bytes of padding at the end of the row are untouched.
            let pad = row + spec.width as usize * 4;
            assert_eq!(&f[pad..pad + 8], &base[pad..pad + 8]);
        }
        // The frame holds the background and the three colours drawn, all dimmed.
        assert!(seen.len() >= 4);
        assert!(seen.contains(&PALETTE[usize::from(pal::ALERT)]));
    }
}

#[test]
fn a_frame_that_does_not_fit_its_buffer_is_refused_and_left_alone() {
    let spec = FrameSpec {
        width: 64,
        height: 32,
        stride: 64 * 4,
    };
    let mut short = vec![7u8; frame_len(&spec) - 1];
    let was = short.clone();
    assert!(apply_brightness(&spec, &mut short, brightness_new(80).unwrap()).is_err());
    assert_eq!(short, was);
    // Even at full brightness a bad frame is refused.
    assert!(apply_brightness(&spec, &mut short, BRIGHTNESS_FULL).is_err());
    let mut zero = vec![0u8; 16];
    let bad = FrameSpec {
        width: 0,
        height: 1,
        stride: 4,
    };
    assert!(apply_brightness(&bad, &mut zero, BRIGHTNESS_FULL).is_err());
}

// ---- Worst-case block ------------------------------------------------------------------------

/// One target with the longest callsign, every doubt tag, a Mode A line with the longest age, all
/// three alert tags and no ownership entry: the block with the mark at its fullest.
fn worst_block(px: u8) -> (Vec<(u8, String)>, TrafficStats, usize) {
    let mut t = plain(ORD.0, ORD.1, 0x1FF_FFFF, "ABCDEFGH");
    t.flags = T_COAST
        | T_UNCERTAIN
        | T_RADAR_DISAGREES
        | T_MOVE_UNCONFIRMED
        | T_IDENTITY_UNCONFIRMED
        | T_LOW_QUALITY
        | T_GROUND_UNKNOWN
        | T_MEASUREMENT_OLD
        | T_TWO_AIRCRAFT;
    t.r95_m = f32::NAN;
    t.reacq_age_s = 0;
    t.alt_ft = -1_200_000;
    t.gs_dkt = NO_U16 - 1;
    t.meas_age_s = MEAS_AGE_99_PLUS;
    t.ident = 0o7777;
    t.ident_state = IDENT_OBSERVED;
    t.ident_age_s = u32::MAX - 1;
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let alerts = [BlockAlertMark {
        address: 0x1FF_FFFF,
        conflict: AlertState::Acknowledged,
        terrain: AlertState::Acknowledged,
        altitude: AlertState::Acknowledged,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let marks = BlockMarks {
        alerts: &alerts,
        ..BlockMarks::default()
    };
    let st = TrafficStyle {
        block_px: px,
        ..BASE_STYLE
    };
    let mut l = list_new(traffic_caps(1, &st).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    let stats = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &st,
        &mut spans,
        &marks,
    )
    .unwrap();
    let rows = (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (l.texts.size[i], l.text[s..s + n].to_string())
        })
        .collect();
    (rows, stats, l.text.len())
}

#[test]
fn the_fullest_block_with_the_mark_is_never_clipped_at_10_and_17_px() {
    for px in [10u8, 17] {
        let (rows, stats, bytes) = worst_block(px);
        assert_eq!(stats.text_clipped, 0, "px {px}");
        assert_eq!(stats.alert_tags, 1);
        let drawn: usize = rows.iter().map(|r| r.1.len()).sum();
        assert!(drawn <= 129, "{drawn} bytes drawn at {px}");
        // Kept and not drawn: a mark after each of the six rows, and the tags about the altitude.
        assert!(bytes - drawn <= 6 * 2 + 43, "{bytes} bytes at {px}");
        assert!(rows.iter().all(|r| r.0 == px));
        assert_eq!(rows[0].1, "CA LA ALT");
        assert_eq!(rows[1].1, "ABCDEFGH*");
        // The new tag shares the tag row with the others and takes no alert row's place.
        assert!(rows.iter().any(|r| r.1.contains("ID? 2AC? LQ")), "{rows:?}");
        // The longest row is the tags row; the mark made the callsign row 9 characters.
        assert!(rows.len() >= 5, "{rows:?}");
    }
}

// ---- Text sizes ------------------------------------------------------------------------------

// REQ: OA-DSP-122
#[test]
fn with_no_profile_every_size_is_todays_constant_by_number() {
    let t = text_sizes(None).unwrap();
    assert_eq!(
        [
            t.block,
            t.traffic_notice,
            t.banner,
            t.safety_label,
            t.note,
            t.strip_note,
            t.surveillance_lost,
            t.ca_status,
            t.map_label,
            t.legend,
            t.hidden_legend,
            t.ownership,
            t.status_area,
            t.strip_mode,
            t.strip_alert,
            t.strip_safety,
            t.strip_notice,
        ],
        [10, 12, 12, 10, 12, 7, 24, 12, 12, 12, 9, 10, 10, 7, 10, 10, 8]
    );
}

// Derivation: the safety row of the status strip was 8 px, which at the default profile is 19.3
// arc minutes against the 24 the quick class holds it to (OA-DIF-030); it is 10 px now, so the
// default profile raises no size: every size it gives is today's.
// REQ: OA-DSP-122
#[test]
fn the_default_profile_raises_no_size_because_every_size_already_meets_its_class() {
    assert_eq!(
        text_sizes(Some(&DEFAULT_PROFILE)).unwrap(),
        text_sizes(None).unwrap()
    );
}

// REQ: OA-DSP-122
#[test]
fn at_250_um_600_mm_each_size_meets_its_class() {
    let p = prof(250, 600);
    let t = text_sizes(Some(&p)).unwrap();
    // Read quickly: at least 17. Other: at least 12.
    for q in [
        t.block,
        t.banner,
        t.surveillance_lost,
        t.ca_status,
        t.strip_safety,
    ] {
        assert!(q >= 17, "{q}");
    }
    for o in [
        t.traffic_notice,
        t.safety_label,
        t.note,
        t.strip_note,
        t.map_label,
        t.legend,
        t.hidden_legend,
        t.ownership,
        t.status_area,
        t.strip_mode,
        t.strip_alert,
        t.strip_notice,
    ] {
        assert!(o >= 12, "{o}");
    }
    assert_eq!((t.block, t.strip_note, t.surveillance_lost), (17, 12, 24));
    assert!(text_sizes(Some(&prof(50, 2000))).is_err());
}

// ---- The strip takes its sizes from TextSizes --------------------------------------------------

// REQ: OA-DSP-122
#[test]
fn the_strip_plan_at_todays_sizes_is_the_no_argument_plan() {
    use oa_display::status_strip::{regional_status_plan, regional_status_plan_with};
    assert_eq!(TEXT_SIZES_TODAY, text_sizes(None).unwrap());
    assert_eq!(
        regional_status_plan_with(&TEXT_SIZES_TODAY).unwrap(),
        regional_status_plan().unwrap()
    );
}

// REQ: OA-DSP-122
#[test]
fn the_strip_plan_rows_take_their_sizes_from_the_sizes_given() {
    use oa_display::status_strip::{regional_status_plan_with, StatusStripRow as R};
    let sizes = TextSizes {
        strip_mode: 9,
        strip_alert: 14,
        strip_safety: 17,
        strip_notice: 11,
        ..TEXT_SIZES_TODAY
    };
    let plan = regional_status_plan_with(&sizes).unwrap();
    let size = |r| plan.row(r).unwrap().size();
    assert_eq!(size(R::Mode), 9);
    assert_eq!(size(R::Console(0)), 9);
    assert_eq!(size(R::Console(1)), 9);
    assert_eq!(size(R::MsawHeading), 14);
    assert_eq!(size(R::FinalHeading), 14);
    assert_eq!(size(R::MsawOverflow), 14);
    assert_eq!(size(R::FinalOverflow), 14);
    assert_eq!(size(R::Safety(0)), 17);
    assert_eq!(size(R::Safety(1)), 17);
    assert_eq!(size(R::DataBlockOmitted), 11);
    assert_eq!(size(R::TrackLoss), 11);
    // Larger rows push the inset down.
    let today = oa_display::status_strip::regional_status_plan().unwrap();
    assert!(plan.top_inset_px() > today.top_inset_px());
}

// ---- Pitches and anchors follow the size: base + (size - base_size) * 7 / 6 --------------------

// REQ: OA-DSP-122
#[test]
fn a_pitch_follows_its_size_by_the_stated_formula_and_never_shrinks() {
    // At the base size the pitch is the base.
    assert_eq!(follow_size(14, 10, 10), Some(14));
    // 17 px from 10: 7 steps * 7 / 6 = 8 (rounded down).
    assert_eq!(follow_size(14, 10, 17), Some(22));
    assert_eq!(follow_size(14, 10, 11), Some(15));
    assert_eq!(follow_size(14, 10, 12), Some(16));
    // 17 px from 7: 10 * 7 / 6 = 11; from 8: 9 * 7 / 6 = 10.
    assert_eq!(follow_size(14, 7, 17), Some(25));
    assert_eq!(follow_size(12, 8, 17), Some(22));
    // A size under the base never shrinks it.
    assert_eq!(follow_size(14, 10, 7), Some(14));
    // Overflow is refused, one under the limit is not.
    assert_eq!(follow_size(u32::MAX, 10, 17), None);
    assert_eq!(follow_size(u32::MAX - 8, 10, 17), Some(u32::MAX));
    assert_eq!(follow_size(u32::MAX - 7, 10, 17), None);
}

// REQ: OA-DSP-122
#[test]
fn the_strip_row_pitches_are_todays_at_todays_sizes_and_follow_at_17_px() {
    use oa_display::status_strip::{regional_status_plan_with, StatusStripRow as R};
    let today = regional_status_plan_with(&TEXT_SIZES_TODAY).unwrap();
    let pitch = |p: &oa_display::status_strip::RegionalStatusPlan, r| p.row(r).unwrap().pitch_px();
    assert_eq!(pitch(&today, R::Mode), 14);
    assert_eq!(pitch(&today, R::MsawHeading), 14);
    assert_eq!(pitch(&today, R::Safety(0)), 14);
    assert_eq!(pitch(&today, R::DataBlockOmitted), 10);
    assert_eq!(pitch(&today, R::TrackLoss), 10);
    assert_eq!(pitch(&today, R::Console(0)), 9);
    let big = TextSizes {
        strip_mode: 17,
        strip_alert: 17,
        strip_safety: 17,
        strip_notice: 17,
        ..TEXT_SIZES_TODAY
    };
    let plan = regional_status_plan_with(&big).unwrap();
    assert_eq!(pitch(&plan, R::Mode), 25);
    assert_eq!(pitch(&plan, R::MsawHeading), 22);
    assert_eq!(pitch(&plan, R::FinalOverflow), 22);
    assert_eq!(pitch(&plan, R::Safety(1)), 22);
    assert_eq!(pitch(&plan, R::DataBlockOmitted), 20);
    assert_eq!(pitch(&plan, R::TrackLoss), 20);
    assert_eq!(pitch(&plan, R::Console(1)), 20);
}

// REQ: OA-DSP-122
#[test]
fn the_status_area_rows_and_the_ownership_line_move_with_their_size_by_number() {
    use oa_display::list::{list_new, ALIGN_RIGHT};
    use oa_display::ownership::*;
    use oa_display::project::projection_new;
    use oa_display::status_area::*;
    let proj = projection_new(419_786_000, -879_048_000, 30.0, 900, 600, 104).unwrap();
    let inputs = StatusAreaInputs {
        utc_seconds_of_day: Some(0),
        range_nm: 30,
        altimeter_hundredths: Some(2992),
        filter_low_hundreds: Some(50),
        filter_high_hundreds: Some(400),
        surveillance: SurveillanceState::Normal,
        unowned_tracks: 0,
    };
    for (size, pitch) in [(10u8, 14i32), (17, 22)] {
        let sizes = TextSizes {
            status_area: size,
            ownership: size,
            ..TEXT_SIZES_TODAY
        };
        let mut l = list_new(status_area_caps()).unwrap();
        build_status_area_with(&mut l, &proj, &inputs, &sizes).unwrap();
        for k in 0..STATUS_ROWS {
            assert_eq!(
                l.texts.y[k],
                (104 + 8 + pitch * k as i32) * 16,
                "{size} {k}"
            );
        }
        let line = OwnershipLine::from(OwnershipStatus {
            callsign: *b"DAL56\0\0\0",
            current_owner: *b"ZAU12\0\0\0",
            phase: OwnershipPhase::Current,
        });
        let mut l = list_new(ownership_caps()).unwrap();
        build_ownership_line_with(&mut l, &proj, &line, &sizes).unwrap();
        let from_bottom = if size == 10 { 42 } else { 50 };
        assert_eq!(l.texts.y[0], (600 - from_bottom) * 16, "{size}");
        assert_eq!(l.texts.align[0], ALIGN_RIGHT);
    }
}

// Derivation: the alert lists and the pair label are quick-read text like the data blocks, so a
// profile gives them the data block's size, and none gives today's 10 and 10.
// REQ: OA-DSP-129
#[test]
fn the_alert_lists_and_the_pair_label_follow_the_profile_like_the_data_blocks() {
    let today = text_sizes(None).unwrap();
    assert_eq!((today.alert_list, today.pair_label), (10, 10));
    assert_eq!(today, TEXT_SIZES_TODAY);
    for (pitch, distance, px) in [
        (350u16, 500u16, 10u8),
        (250, 600, 17),
        (250, 800, 23),
        (300, 700, 17),
    ] {
        let p = profile_new(pitch, distance).unwrap();
        let sizes = text_sizes(Some(&p)).unwrap();
        assert_eq!(
            (sizes.alert_list, sizes.pair_label, sizes.block),
            (px, px, px),
            "{pitch} {distance}"
        );
    }
    use oa_display::alert_list::pitch_px;
    assert_eq!(
        (pitch_px(10), pitch_px(13), pitch_px(17)),
        (Some(16), Some(19), Some(24))
    );
}

// Derivation: the coast list is quick-read text like the data blocks, so a profile gives it the
// data block's size, none gives today's 10, and its pitch is 14 at 10 px and grows by 7/6 px a step.
// REQ: OA-DSP-129
#[test]
fn the_coast_list_follows_the_profile_like_the_data_blocks() {
    assert_eq!(text_sizes(None).unwrap().coast_list, 10);
    for (pitch, distance, px) in [(350u16, 500u16, 10u8), (250, 600, 17), (250, 800, 23)] {
        let p = profile_new(pitch, distance).unwrap();
        assert_eq!(text_sizes(Some(&p)).unwrap().coast_list, px);
    }
    use oa_display::coast_list::coast_list_pitch_px;
    assert_eq!(
        (
            coast_list_pitch_px(10),
            coast_list_pitch_px(13),
            coast_list_pitch_px(17)
        ),
        (Some(14), Some(17), Some(22))
    );
}

// ---- Scaled text sizes (OA-DEMO-031) -----------------------------------------------------------

fn size_list(t: &TextSizes) -> [u8; 20] {
    [
        t.block,
        t.traffic_notice,
        t.banner,
        t.safety_label,
        t.note,
        t.strip_note,
        t.surveillance_lost,
        t.ca_status,
        t.map_label,
        t.legend,
        t.hidden_legend,
        t.ownership,
        t.status_area,
        t.strip_mode,
        t.strip_alert,
        t.strip_safety,
        t.strip_notice,
        t.alert_list,
        t.pair_label,
        t.coast_list,
    ]
}

#[test]
fn scaling_by_one_hundred_percent_is_today_exactly() {
    assert_eq!(text_sizes_scaled(100).unwrap(), TEXT_SIZES_TODAY);
}

#[test]
fn scaled_sizes_round_to_nearest_and_never_shrink_or_fall_with_the_percent() {
    let today = size_list(&TEXT_SIZES_TODAY);
    let mut before = today;
    for percent in 100..=250u16 {
        let now = size_list(&text_sizes_scaled(percent).unwrap());
        for i in 0..now.len() {
            assert!(now[i] >= today[i], "size {i} at {percent}");
            assert!(now[i] >= before[i], "size {i} fell at {percent}");
            let exact = u32::from(today[i]) * u32::from(percent);
            assert_eq!(u32::from(now[i]), (exact + 50) / 100);
        }
        before = now;
    }
    assert_eq!(text_sizes_scaled(150).unwrap().block, 15);
    assert_eq!(text_sizes_scaled(200).unwrap().block, 20);
}

#[test]
fn a_text_scale_outside_100_to_250_is_refused() {
    assert_eq!(
        text_sizes_scaled(99),
        Err(ProfileError::TextPercentOutOfRange(99))
    );
    assert_eq!(
        text_sizes_scaled(251),
        Err(ProfileError::TextPercentOutOfRange(251))
    );
    assert_eq!(
        text_sizes_scaled(0),
        Err(ProfileError::TextPercentOutOfRange(0))
    );
    assert!(text_sizes_scaled(250).is_ok());
    assert!(text_sizes_scaled(100).is_ok());
}
