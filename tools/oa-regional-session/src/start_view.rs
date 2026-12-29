//! Where a session on an adaptation package starts its scope (OA-MIG-502): over the facility the
//! package is of, so that nothing in the program says where that is.

use oa_adapt::manifest::VerifiedPackage;
use oa_airspace::core::model::{boundary_source, str_or_empty, stratum, Model};
use oa_display::core::project::{MAX_RANGE_NM, NM_M};
use oa_geo::{wgs84, LatLon};

use crate::review_view::{resolve_regional_review_view, RegionalReviewView};
use crate::runtime::{regional_new_from_issued_package, RegionalRunProfile, RegionalRuntime};
use crate::surveillance::SurveillanceConfig;

/// The least range of a start view, that of an airport's review view.
const MIN_VIEW_NM: f64 = 60.0;
const HALF_TURN_E7: i64 = 1_800_000_000;

/// The console's runtime on `package`, at the package's own start view.
pub(crate) fn regional_on_package(
    package: VerifiedPackage,
    centre: [u8; 4],
    profile: RegionalRunProfile,
) -> Result<RegionalRuntime, String> {
    let cfg = facility_view(package.model())?;
    regional_new_from_issued_package(package, centre, cfg, profile)
}

/// The start view of a run on a package's `model` with the review view `view`. An overview or a
/// detailed view is centred the same and keeps the range of `run`, which its name states.
pub(crate) fn package_view(
    model: &Model,
    view: Option<RegionalReviewView>,
    run: SurveillanceConfig,
) -> Result<SurveillanceConfig, String> {
    let mut own = facility_view(model)?;
    let Some(view) = view else {
        return Ok(own);
    };
    own.range_nm = run.range_nm;
    resolve_regional_review_view(model, view, own)
}

/// The middle of the facility and a range that holds all of it: a center's own boundary, or the
/// airports a terminal facility serves.
fn facility_view(model: &Model) -> Result<SurveillanceConfig, String> {
    let places: Vec<(i32, i32)> = match &model.terminal {
        Some(terminal) => terminal
            .airports
            .iter()
            .filter_map(|at| {
                let points = &model.points;
                Some((*points.lat.get(at.row())?, *points.lon.get(at.row())?))
            })
            .collect(),
        None => center_boundary(model),
    };
    holding(&places).ok_or_else(|| {
        format!(
            "the adaptation has no boundary of its own facility {:?}: no scope is started",
            model.facility()
        )
    })
}

fn center_boundary(model: &Model) -> Vec<(i32, i32)> {
    let b = &model.boundaries;
    b.source
        .iter()
        .zip(&b.stratum)
        .zip(&b.facility)
        .zip(&b.vertices)
        .filter(|(((source, at), facility), _)| {
            **source == boundary_source::NASR_ARB
                && matches!(
                    **at,
                    stratum::ARTCC_HIGH | stratum::ARTCC_LOW | stratum::ARTCC_UNLIMITED
                )
                && str_or_empty(&model.strings, **facility) == model.meta.artcc
        })
        .flat_map(|(_, span)| {
            let from = span.start.row();
            let to = from.saturating_add(span.len as usize);
            model.vertices.get(from..to).unwrap_or_default()
        })
        .map(|at| (at.lat, at.lon))
        .collect()
}

/// The view centred on the box of `places`, `None` when there are none. Longitudes are taken east
/// of the first place, so a box over the antimeridian stays one box.
fn holding(places: &[(i32, i32)]) -> Option<SurveillanceConfig> {
    let wrap = |lon: i64| (lon + HALF_TURN_E7).rem_euclid(2 * HALF_TURN_E7) - HALF_TURN_E7;
    let &(_, first) = places.first()?;
    let east = |lon: i32| wrap(i64::from(lon) - i64::from(first));
    let low = places.iter().map(|at| i64::from(at.0)).min()?;
    let high = places.iter().map(|at| i64::from(at.0)).max()?;
    let west = places.iter().map(|at| east(at.1)).min()?;
    let far = places.iter().map(|at| east(at.1)).max()?;
    let centre_lat_e7 = i32::try_from((low + high) / 2).ok()?;
    let centre_lon_e7 = i32::try_from(wrap(i64::from(first) + (west + far) / 2)).ok()?;
    let place = |lat: i32, lon: i32| LatLon::new(f64::from(lat) * 1e-7, f64::from(lon) * 1e-7).ok();
    let centre = place(centre_lat_e7, centre_lon_e7)?;
    let mut reach_m = 0.0_f64;
    for &(lat, lon) in places {
        let away = wgs84().inverse(centre, place(lat, lon)?).ok()?;
        reach_m = reach_m.max(away.distance_m);
    }
    // The projection draws a place a little farther out than it is: 2 % covers it past 1,000 NM.
    let range_nm = oa_ieee::ceil(reach_m * 1.02 / NM_M).clamp(MIN_VIEW_NM, MAX_RANGE_NM);
    Some(SurveillanceConfig {
        centre_lat_e7,
        centre_lon_e7,
        range_nm,
    })
}

#[cfg(test)]
#[path = "start_view_tests.rs"]
pub(crate) mod tests;
