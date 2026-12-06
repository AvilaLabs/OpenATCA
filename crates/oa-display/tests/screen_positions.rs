//! The screen positions a target set keeps from its build: read only while they are current
//! (same projection, no target pushed or cleared since), and then exactly what projecting each
//! target gives, so a frame is the same with or without them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::project::{projection_new, Projection};
use oa_display::safety::*;
use oa_display::scene::LEGEND_STRIP_PX;
use oa_display::traffic::*;
use oa_safety::inhibit::*;
use oa_safety::net::*;

const S: i64 = 1_000_000_000;
const NOW: i64 = 1_795_096_800 * S;

/// A longitude a little east of `lo`, or west where that would leave the globe.
fn nudged(lo: i32, by: i32) -> i32 {
    if lo + by > 1_800_000_000 {
        lo - by
    } else {
        lo + by
    }
}

fn target(lat_e7: i32, lon_e7: i32, addr: u32) -> Target {
    Target {
        lat_e7,
        lon_e7,
        track_ddeg: 900,
        gs_dkt: 2500,
        alt_ft: 3000,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: *b"UAL123\0\0",
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: 50.0,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

/// The projections the sweeps run over: the middle latitudes, both poles, the antimeridian on
/// both sides, the equator and the prime meridian, near and far ranges, two frame sizes.
fn projections() -> Vec<Projection> {
    let mut out = Vec::new();
    for (lat, lon) in [
        (419_786_000, -879_048_000),
        (0, 0),
        (899_000_000, 0),
        (-899_000_000, 1_000_000),
        (0, 1_799_000_000),
        (0, -1_799_000_000),
        (640_000_000, 1_790_000_000),
    ] {
        for range in [5.0, 60.0, 250.0, 1_200.0] {
            for (w, h, inset) in [(800, 600, LEGEND_STRIP_PX), (1920, 1080, 120)] {
                if let Ok(p) = projection_new(lat, lon, range, w, h, inset) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Positions over the globe: a grid of latitudes and longitudes with the poles, the antimeridian
/// and its neighbours.
fn positions() -> Vec<(i32, i32)> {
    let lats: Vec<i32> = (-90..=90)
        .step_by(9)
        .map(|d| d * 10_000_000)
        .chain([899_999_999, -899_999_999, 900_000_000, -900_000_000])
        .collect();
    let lons: Vec<i32> = (-180..=180)
        .step_by(20)
        .map(|d| d * 10_000_000)
        .chain([
            1_799_999_999,
            -1_799_999_999,
            1_800_000_000,
            -1_800_000_000,
            1,
        ])
        .collect();
    lats.iter()
        .flat_map(|&la| lons.iter().map(move |&lo| (la, lo)))
        .collect()
}

/// What the prepare step does: every position that is on the map goes in with its place on the
/// screen, every other one without (the set takes it, so the tests see the recompute for it
/// too), then the set is sealed for `proj`.
fn built_with_points(proj: &Projection, at: &[(i32, i32)]) -> TargetSet {
    let mut set = targets_new(at.len() + 1).unwrap();
    targets_clear(&mut set);
    for (k, &(la, lo)) in at.iter().enumerate() {
        let t = target(la, lo, 0x00ab_0000 + u32::try_from(k).unwrap());
        match map_position(proj, la, lo) {
            MapPos::On(point) => targets_push_at(&mut set, &t, point).unwrap(),
            _ => {
                let _ = targets_push(&mut set, &t);
            }
        }
    }
    targets_seal_screen(&mut set, proj);
    set
}

/// The same targets with no screen position at all.
fn built_plain(at: &[(i32, i32)]) -> TargetSet {
    let mut set = targets_new(at.len() + 1).unwrap();
    for (k, &(la, lo)) in at.iter().enumerate() {
        let _ = targets_push(
            &mut set,
            &target(la, lo, 0x00ab_0000 + u32::try_from(k).unwrap()),
        );
    }
    set
}

fn traffic_of(proj: &Projection, set: &TargetSet) -> (DisplayList, String) {
    let mut list = list_new(
        caps_add(
            &traffic_caps(set.len_hint(), &DEFAULT_STYLE).unwrap(),
            &safety_caps(),
        )
        .unwrap(),
    )
    .unwrap();
    let stats = build_traffic(&mut list, proj, &oa_geo::wgs84(), set, &DEFAULT_STYLE).unwrap();
    (list, format!("{stats:?}"))
}

fn banner_of(proj: &Projection, set: &TargetSet) -> (DisplayList, String) {
    let mut states = state_table_new(10 * S, 5 * S).unwrap();
    for n in NETS {
        state_report(&mut states, n, NetReport::Running, NOW, NOW).unwrap();
    }
    state_report(
        &mut states,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::Maintenance,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let inhibits = Box::new(inhibits_new());
    let feeds = [FeedStatus {
        name: *b"ADSB\0\0\0\0",
        state: FeedState::Live,
    }];
    let scene = SafetyScene {
        states: &states,
        inhibits: &inhibits,
        now_ns: NOW,
        feeds: &feeds,
        newest_track_ns: Some(NOW - S),
        frozen_limit_ns: 5 * S,
        targets: set,
        probe: oa_display::core::safety::ProbeBanner::default(),
    };
    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut list, proj, &scene).unwrap();
    (list, format!("{stats:?}"))
}

trait LenHint {
    fn len_hint(&self) -> usize;
}

impl LenHint for TargetSet {
    fn len_hint(&self) -> usize {
        targets_len(self).max(1)
    }
}

// Over every projection and every position (the poles, the antimeridian and its neighbours,
// positions off the map and positions that do not project), the position a sealed set hands back
// is `map_position` of the target, and a target pushed without one has none.
// REQ: OA-DSP-060
#[test]
fn every_stored_position_is_what_projecting_the_target_gives() {
    let at = positions();
    let (mut on, mut other, mut checked) = (0usize, 0usize, 0usize);
    for proj in projections() {
        let set = built_with_points(&proj, &at);
        let (xs, ys) = targets_screen(&set, &proj).expect("a sealed set is current");
        let cols = targets_columns(&set);
        assert_eq!(xs.len(), cols.lat_e7.len());
        for (k, (&la, &lo)) in cols.lat_e7.iter().zip(cols.lon_e7).enumerate() {
            match map_position(&proj, la, lo) {
                MapPos::On(point) => {
                    assert_eq!((xs[k], ys[k]), point, "{la} {lo} {proj:?}");
                    on += 1;
                }
                _ => {
                    assert_eq!((xs[k], ys[k]), (i32::MIN, i32::MIN), "{la} {lo}");
                    other += 1;
                }
            }
            checked += 1;
        }
    }
    assert!(
        on > 500 && other > 500 && checked > 20_000,
        "{on} {other} {checked}"
    );
}

// A frame drawn from a sealed set is the frame drawn from the same targets with no positions: the
// traffic list and its counts, and the banner (its counts of targets under it) are equal.
// REQ: OA-DSP-060
#[test]
fn a_frame_from_stored_positions_is_the_frame_from_projecting_each_target() {
    let at = positions();
    let mut banners_with_targets_under = 0usize;
    for (n, proj) in projections().into_iter().enumerate() {
        if n % 3 != 0 {
            continue;
        }
        let kept = built_with_points(&proj, &at);
        let plain = built_plain(&at);
        assert!(targets_screen(&kept, &proj).is_some());
        assert!(targets_screen(&plain, &proj).is_none());
        let (a_list, a_stats) = traffic_of(&proj, &kept);
        let (b_list, b_stats) = traffic_of(&proj, &plain);
        assert_eq!(a_stats, b_stats, "{proj:?}");
        assert!(a_list == b_list, "traffic list differs for {proj:?}");
        let (a_list, a_stats) = banner_of(&proj, &kept);
        let (b_list, b_stats) = banner_of(&proj, &plain);
        assert_eq!(a_stats, b_stats, "{proj:?}");
        assert!(a_list == b_list, "banner list differs for {proj:?}");
        banners_with_targets_under += usize::from(!a_stats.contains("targets_under_banner: 0"));
    }
    // Some of the frames have targets under the banner, so that count is under test.
    assert!(banners_with_targets_under > 0);
}

// A set changed after its positions were made is not read from: a target pushed without a
// position, a clear with new targets, a seal for another projection and a projection that
// changed all send the reader back to projecting, and the frame is exact. A position that is
// wrong on purpose shows where it is read, and where it is not.
// REQ: OA-DSP-060
#[test]
fn a_set_changed_after_its_positions_were_made_is_projected_afresh_with_exact_output() {
    let all_positions = positions();
    let on_map = |p: &Projection| {
        all_positions
            .iter()
            .filter(|&&(la, lo)| matches!(map_position(p, la, lo), MapPos::On(_)))
            .count()
    };
    let proj = projections().into_iter().max_by_key(on_map).unwrap();
    let at: Vec<(i32, i32)> = positions()
        .into_iter()
        .filter(|&(la, lo)| matches!(map_position(&proj, la, lo), MapPos::On(_)))
        .take(40)
        .collect();
    assert!(at.len() >= 4, "{}", at.len());
    let extra = (at[0].0, nudged(at[0].1, 3_000));
    let truth = |positions: &[(i32, i32)]| built_plain(positions);

    // Wrong positions, sealed and current: they are what the frame draws (the control).
    let mut wrong = targets_new(at.len() + 1).unwrap();
    for (k, &(la, lo)) in at.iter().enumerate() {
        targets_push_at(
            &mut wrong,
            &target(la, lo, 0x00ab_0000 + u32::try_from(k).unwrap()),
            (800, 800),
        )
        .unwrap();
    }
    targets_seal_screen(&mut wrong, &proj);
    assert!(targets_screen(&wrong, &proj).is_some());
    assert!(traffic_of(&proj, &wrong).0 != traffic_of(&proj, &truth(&at)).0);

    // A target pushed after the seal: not current, and the frame is the plain one.
    let k = u32::try_from(at.len()).unwrap();
    targets_push(&mut wrong, &target(extra.0, extra.1, 0x00ab_0000 + k)).unwrap();
    assert!(targets_screen(&wrong, &proj).is_none());
    let mut all = at.clone();
    all.push(extra);
    assert!(traffic_of(&proj, &wrong).0 == traffic_of(&proj, &truth(&all)).0);
    assert_eq!(
        traffic_of(&proj, &wrong).1,
        traffic_of(&proj, &truth(&all)).1
    );
    assert!(banner_of(&proj, &wrong).0 == banner_of(&proj, &truth(&all)).0);

    // A target pushed with a position after the seal is no different.
    let mut wrong = built_with_points(&proj, &at);
    targets_push_at(
        &mut wrong,
        &target(extra.0, extra.1, 0x00ab_0000 + k),
        (800, 800),
    )
    .unwrap();
    assert!(targets_screen(&wrong, &proj).is_none());
    assert!(traffic_of(&proj, &wrong).0 == traffic_of(&proj, &truth(&all)).0);

    // A clear, then the same number of other targets with wrong positions, never sealed.
    let mut changed = built_with_points(&proj, &at);
    targets_clear(&mut changed);
    assert!(targets_screen(&changed, &proj).is_none());
    for (j, &(la, lo)) in at.iter().enumerate() {
        targets_push_at(
            &mut changed,
            &target(la, nudged(lo, 1), 0x00ab_0000 + u32::try_from(j).unwrap()),
            (800, 800),
        )
        .unwrap();
    }
    assert!(targets_screen(&changed, &proj).is_none());
    let moved: Vec<(i32, i32)> = at.iter().map(|&(la, lo)| (la, nudged(lo, 1))).collect();
    assert!(traffic_of(&proj, &changed).0 == traffic_of(&proj, &truth(&moved)).0);

    // Sealed for one projection, read for another.
    let other = projections().into_iter().find(|p| *p != proj).unwrap();
    let mut sealed_elsewhere = built_with_points(&other, &at);
    assert!(targets_screen(&sealed_elsewhere, &other).is_some());
    assert!(targets_screen(&sealed_elsewhere, &proj).is_none());
    assert!(traffic_of(&proj, &sealed_elsewhere).0 == traffic_of(&proj, &truth(&at)).0);
    assert!(banner_of(&proj, &sealed_elsewhere).0 == banner_of(&proj, &truth(&at)).0);

    // Marking targets changes flags and no position: the positions stay current.
    let marked = targets_mark(&mut sealed_elsewhere, &[0x00ab_0000], T_CA_INHIBITED);
    assert_eq!(marked, 1);
    assert!(targets_screen(&sealed_elsewhere, &other).is_some());

    // A checkpoint carries them, and clears with the set.
    let kept = built_with_points(&proj, &at);
    let copy = targets_checkpoint(&kept).unwrap();
    assert!(targets_screen(&copy, &proj).is_some());
    assert!(copy == kept);
    // Sets with different positions made but the same targets are equal.
    assert!(built_plain(&at) == built_with_points(&proj, &at));
}
