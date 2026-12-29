#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_airspace::core::geom::area_inside_e7;

use super::*;
use crate::notam_shape::Limits;

/// An invented restriction's area: a square 0.1 degrees a side.
fn restriction(limits: (Alt, Alt)) -> SuaArea {
    SuaArea {
        id: crate::sua::parse_id("T0044/30").unwrap(),
        name: "QQA Z0044/30".to_owned(),
        start: crate::sua::SuaStatus::Unknown,
        status: crate::sua::SuaStatus::Active,
        explicit: true,
        rings: vec![vec![
            (410_000_000, -871_000_000),
            (411_000_000, -871_000_000),
            (411_000_000, -870_000_000),
            (410_000_000, -870_000_000),
        ]],
        limits: Some(Limits {
            at: limits,
            stated: String::new(),
        }),
        volumes_left_out: 0,
        schedule: None,
        from_schedule: false,
        hold: None,
    }
}

// Derivation: a floor above the ground or at it is the surface; a ceiling above the ground is the
// terrain's span under the area added to it, 500 to 900 ft here.
// REQ: OA-DSP-207
#[test]
fn a_restriction_is_probed_between_the_altitudes_the_probe_can_state() {
    let terrain = |_: f64, _: f64, _: f64, _: f64| Some((500, 900));
    let none = |_: f64, _: f64, _: f64, _: f64| None;
    let surface = SUA_SURFACE_FLOOR_MSL_FT;
    let ground = (ALT_GROUND, false);
    for (limits, expected) in [
        ((ground, (17_999, false)), (surface, 17_999)),
        (((2000, false), (18_000, false)), (2000, 18_000)),
        (((500, true), (9000, false)), (surface, 9000)),
        (
            (ground, (ALT_UNLIMITED, false)),
            (surface, SUA_UNLIMITED_CEILING_MSL_FT),
        ),
    ] {
        let volume = volume_of(&restriction(limits), &none).unwrap();
        assert_eq!(volume.bands().0 .0, expected.0, "{limits:?}");
        assert_eq!(volume.bands().1 .0, expected.1, "{limits:?}");
        assert!(area_inside_e7(&volume.area, 410_500_000, -870_500_000).unwrap());
    }
    let above = restriction((ground, (3000, true)));
    assert!(volume_of(&above, &none).is_none());
    let volume = volume_of(&above, &terrain).unwrap();
    assert_eq!(volume.bands().1, (3500, 3900));
    assert!(follows(&volume, &above));
    let mut moved = above.clone();
    moved.rings[0][0].0 += 1;
    assert!(!follows(&volume, &moved));
    assert!(!follows(&volume, &restriction((ground, (4000, true)))));
}

// Derivation: T0045 holds first and T0044 after it. A session that goes on from a state has both at
// once. The order of the volumes is that of the probe's rows, so it must be the same: by name, after
// the volumes of the model.
// REQ: OA-DSP-207
#[test]
fn the_order_of_the_volumes_does_not_tell_which_restriction_came_first() {
    let none = |_: f64, _: f64, _: f64, _: f64| None;
    let first = restriction(((ALT_GROUND, false), (9000, false)));
    let mut second = first.clone();
    second.id = crate::sua::parse_id("T0045/30").unwrap();
    let of_model = SuaVolume {
        sua_id: crate::sua::parse_id("R-2501E").ok(),
        ..volume_of(&first, &none).unwrap()
    };
    let names = |rounds: &[&[&SuaArea]]| {
        let mut volumes = vec![of_model.clone()];
        for areas in rounds {
            let mut set = SuaSet::default();
            set.areas.extend(areas.iter().map(|&area| area.clone()));
            follow(&mut volumes, &set, &none);
        }
        volumes.iter().map(|v| v.sua_id).collect::<Vec<_>>()
    };
    let at_once = names(&[&[&first, &second]]);
    assert_eq!(at_once, [of_model.sua_id, Some(first.id), Some(second.id)]);
    assert_eq!(names(&[&[&second], &[&first, &second]]), at_once);
}
