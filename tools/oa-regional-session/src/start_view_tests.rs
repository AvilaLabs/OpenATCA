//! The start view over two made-up facilities in different places (OA-MIG-502).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_airspace::core::model::{self, boundary_source, stratum, Model, PosE7};
use oa_airspace::core::terminal::Terminal;
use oa_display::core::project::{project, projection_new};

use super::*;
use crate::surveillance::{FRAME_HEIGHT, FRAME_WIDTH};

/// Gives `model` the low boundary of its own center: a square of 4 degrees about a place.
pub(crate) fn with_boundary(model: &mut Model, lat_e7: i32, lon_e7: i32) {
    const HALF: i32 = 20_000_000;
    let wrap = |lon: i64| (lon + HALF_TURN_E7).rem_euclid(2 * HALF_TURN_E7) - HALF_TURN_E7;
    for (north, east) in [(1, -1), (1, 1), (-1, 1), (-1, -1)] {
        model.vertices.push(PosE7 {
            lat: lat_e7 + north * HALF,
            lon: i32::try_from(wrap(i64::from(lon_e7) + i64::from(east * HALF))).unwrap(),
        });
    }
    model.strings.text.push_str(&model.meta.artcc);
    let end = u32::try_from(model.strings.text.len()).unwrap();
    model.strings.offsets.push(end);
    let name = model::StrIx::new(u32::try_from(model::str_count(&model.strings) - 1).unwrap());
    let b = &mut model.boundaries;
    b.source.push(boundary_source::NASR_ARB);
    b.stratum.push(stratum::ARTCC_LOW);
    b.edge_interp.push(model::edge_interp::UNKNOWN);
    b.multiple.push(0);
    b.facility.push(name);
    b.name.push(name);
    b.floor_ft.push(model::ALT_NONE);
    b.ceiling_ft.push(model::ALT_NONE);
    b.vertices.push(model::Span {
        start: model::VertexIx::new(0),
        len: 4,
    });
    b.segs.push(model::Span {
        start: model::SegIx::new(0),
        len: 0,
    });
    model::bit_push(&mut b.floor_agl, false);
    model::bit_push(&mut b.ceiling_agl, false);
    b.time_code.push(model::time_code::UNKNOWN);
    b.level.push(model::level::UNKNOWN);
    model::bit_push(&mut b.incomplete, false);
}

fn made_up(artcc: &str) -> Model {
    model::empty_model(model::Meta {
        nasr_effective: 20_261_101,
        cifp_cycle: 2611,
        artcc: artcc.to_owned(),
        ..model::Meta::default()
    })
}

const RUN: SurveillanceConfig = SurveillanceConfig {
    centre_lat_e7: 0,
    centre_lon_e7: 0,
    range_nm: 180.0,
};

// Without the rule both views are the run's: the centre assertions fail. A range that did not
// reach the corners fails the last one, and so does a box taken the long way round the globe.
// REQ: OA-MIG-502
#[test]
fn each_facility_starts_over_its_own_boundary_with_all_of_it_in_view() {
    for (artcc, lat, lon) in [
        ("ZQA", 350_000_000, -1_000_000_000),
        ("ZQB", 610_000_000, 1_790_000_000),
    ] {
        let mut model = made_up(artcc);
        with_boundary(&mut model, lat, lon);
        oa_airspace::core::snapshot::encode(&model).expect("a model a package can hold");
        let view = package_view(&model, None, RUN).unwrap();
        assert_eq!((view.centre_lat_e7, view.centre_lon_e7), (lat, lon));
        assert!((120.0..300.0).contains(&view.range_nm), "{}", view.range_nm);
        let overview = package_view(&model, Some(RegionalReviewView::Overview), RUN).unwrap();
        assert_eq!(
            overview,
            SurveillanceConfig {
                range_nm: 180.0,
                ..view
            }
        );
        let (width, height) = (FRAME_WIDTH as u32, FRAME_HEIGHT as u32);
        let drawn = projection_new(lat, lon, view.range_nm, width, height, 0).unwrap();
        for at in &model.vertices {
            let (x, y) = project(&drawn, at.lat, at.lon).unwrap();
            assert!((0..=16 * width as i32).contains(&x), "{artcc} {x}");
            assert!((0..=16 * height as i32).contains(&y), "{artcc} {y}");
        }
    }
}

// Without the refusal a package with no boundary of its own center starts somewhere guessed. A
// terminal facility is placed by the airports it serves, which needs no boundary.
// REQ: OA-MIG-502
#[test]
fn a_package_with_no_boundary_of_its_own_is_refused_and_a_terminal_is_over_its_airports() {
    let mut other = made_up("ZQA");
    with_boundary(&mut other, 350_000_000, -1_000_000_000);
    other.meta.artcc = "ZQB".into();
    let refused = package_view(&other, None, RUN).unwrap_err();
    assert!(
        refused.contains("no boundary of its own facility \"ZQB\""),
        "{refused}"
    );

    let mut terminal = crate::cli::synthetic_model().expect("public synthetic model");
    terminal.terminal = Some(Terminal {
        facility: "T1".into(),
        parents: vec![terminal.meta.artcc.clone()],
        units: Vec::new(),
        airports: vec![model::PointIx::new(0), model::PointIx::new(1)],
    });
    let view = package_view(&terminal, None, RUN).unwrap();
    assert_eq!(
        (view.centre_lat_e7, view.centre_lon_e7, view.range_nm),
        (410_000_000, -860_000_000, 60.0)
    );
}
