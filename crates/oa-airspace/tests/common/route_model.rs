//! A small model built by hand, for the tests of route resolution. Not every test file uses every item.
#![allow(dead_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::core::model::{self, AirwayLegIx, LegIx, Meta, Model, RouteIx, Span, StrIx};
use oa_airspace::core::route::Label;

pub fn fixture() -> Model {
    Model {
        meta: Meta {
            nasr_effective: 20261101,
            cifp_cycle: 2611,
            artcc: "TEST".into(),
            buffer_m: 0,
            nasr_sha256: [0; 32],
            cifp_sha256: [0; 32],
        },
        strings: model::StrTable::default(),
        points: model::Points::default(),
        vertices: Vec::new(),
        boundaries: model::Boundaries::default(),
        segments: model::Segments::default(),
        airways: model::Airways::default(),
        airway_legs: model::AirwayLegs::default(),
        procs: model::Procs::default(),
        routes: model::Routes::default(),
        legs: model::Legs::default(),
        preferred_route_state: model::preferred_route_state::UNAVAILABLE,
        preferred_routes: model::PreferredRoutes::default(),
        preferred_route_segments: model::PreferredRouteSegments::default(),
        mora: model::Mora::default(),
        unresolved: model::Unresolved::default(),
        disagreements: model::Disagreements::default(),
        cycle_override: None,
    }
}

pub fn intern(m: &mut Model, value: &str) -> StrIx {
    let raw = u32::try_from(m.strings.offsets.len() - 1).unwrap();
    m.strings.text.push_str(value);
    m.strings
        .offsets
        .push(u32::try_from(m.strings.text.len()).unwrap());
    StrIx::new(raw)
}

pub fn point(
    m: &mut Model,
    ident: &str,
    region: &str,
    kind: u8,
    lat: i32,
    lon: i32,
) -> model::PointIx {
    let ix = u32::try_from(m.points.kind.len()).unwrap();
    m.points.kind.push(kind);
    m.points.lat.push(lat);
    m.points.lon.push(lon);
    m.points.elev_ft.push(model::ELEV_NONE);
    let ident_ix = intern(m, ident);
    let region_ix = intern(m, region);
    m.points.ident.push(ident_ix);
    m.points.alt_ident.push(StrIx::NONE);
    m.points.region.push(region_ix);
    m.points.scope.push(StrIx::NONE);
    m.points.name.push(StrIx::NONE);
    model::PointIx::new(ix)
}

pub fn label<const N: usize>(value: &str) -> Label<N> {
    let mut bytes = [0; N];
    bytes[..value.len()].copy_from_slice(value.as_bytes());
    Label {
        bytes,
        len: u8::try_from(value.len()).unwrap(),
    }
}

pub fn airway(m: &mut Model, a: model::PointIx, b: model::PointIx, c: model::PointIx) {
    let designator = intern(m, "J12");
    m.airways.designator.push(designator);
    m.airways.location.push(b'H');
    m.airways.legs.push(Span {
        start: AirwayLegIx::new(0),
        len: 2,
    });
    m.airway_legs.from.extend([a, b]);
    m.airway_legs.to.extend([b, c]);
    m.airway_legs.mea_ft.extend([6000, 7000]);
    m.airway_legs.mea_opp_ft.extend([8000, 9000]);
    m.airway_legs.gps_mea_ft.extend([5000, 6000]);
    m.airway_legs.mea_dir.extend([model::compass::EAST; 2]);
    m.airway_legs.gps_mea_dir.extend([model::compass::EAST; 2]);
    for _ in 0..2 {
        model::bit_push(&mut m.airway_legs.gap, false);
        model::bit_push(&mut m.airway_legs.signal_gap, false);
        model::bit_push(&mut m.airway_legs.dogleg, false);
    }
}

pub fn sid(m: &mut Model, airport: model::PointIx, first: model::PointIx, last: model::PointIx) {
    let ident = intern(m, "TEST1");
    m.procs.kind.push(model::proc_kind::SID);
    m.procs.airport.push(airport);
    m.procs.ident.push(ident);
    m.procs.name.push(StrIx::NONE);
    m.procs.routes.push(Span {
        start: RouteIx::new(0),
        len: 1,
    });
    model::bit_push(&mut m.procs.src_nasr, false);
    model::bit_push(&mut m.procs.src_cifp, true);
    model::bit_push(&mut m.procs.coded, true);
    let transition = intern(m, "TRANS");
    m.routes.route_type.push(b'4');
    m.routes.transition.push(transition);
    m.routes.legs.push(Span {
        start: LegIx::new(0),
        len: 2,
    });
    m.legs.fix.extend([first, last]);
    m.legs.center.extend([model::PointIx::NONE; 2]);
    m.legs.path_term.extend([15, 18]);
    m.legs.turn.extend([model::turn::NONE; 2]);
    m.legs.course_mag_cdeg.extend([model::NONE_U16; 2]);
    m.legs.dist_or_time.extend([u32::MAX; 2]);
    m.legs.alt_desc.extend([model::alt_desc::NONE; 2]);
    m.legs.alt1_ft.extend([model::ALT_NONE; 2]);
    m.legs.alt2_ft.extend([model::ALT_NONE; 2]);
    m.legs.speed_kt.extend([model::NONE_U16; 2]);
    model::bit_push(&mut m.legs.dist_is_time, false);
    model::bit_push(&mut m.legs.dist_is_time, false);
}
