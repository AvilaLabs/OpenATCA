//! The temporary flight restrictions of the notices as the conflict probe's volumes (OA-DSP-207),
//! and the status of each special use area on its volumes.

use oa_airspace::core::conflict_probe::SUA_BOX_MARGIN_DEG;
use oa_airspace::core::geom::{build_area_e7, e7_to_deg};
use oa_airspace::core::model::{ALT_GROUND, ALT_UNKNOWN, ALT_UNLIMITED};

use super::RegionalRuntime;
use crate::notam_sua::{is_restriction, Alt};
use crate::probe_cycle::{
    AglLimits, SuaSchedule, SuaVolume, MAX_PROBE_SUA_VOLUMES, SUA_SURFACE_FLOOR_MSL_FT,
    SUA_UNLIMITED_CEILING_MSL_FT,
};
use crate::sua::{SuaArea, SuaSet};
use crate::surveillance;

/// The span of terrain under a box of degrees: south, north, west, east.
type Span<'a> = &'a dyn Fn(f64, f64, f64, f64) -> Option<(i32, i32)>;

/// A volume's floor and ceiling in MSL feet, and the ceiling's feet above the ground when the
/// notice gives it so.
type Bands = (i32, i32, Option<i32>);

/// What a restriction is probed between: a floor above the ground is probed from the surface.
fn bands((low, high): (Alt, Alt)) -> Bands {
    let surface = low.1 || low.0 == ALT_GROUND;
    let floor = if surface {
        SUA_SURFACE_FLOOR_MSL_FT
    } else {
        low.0
    };
    match high {
        (ALT_UNLIMITED, _) => (floor, SUA_UNLIMITED_CEILING_MSL_FT, None),
        (feet, true) => (floor, ALT_UNKNOWN, Some(feet)),
        (feet, false) => (floor, feet, None),
    }
}

/// The terrain under a ring's box widened by the probe's margin.
fn under(ring: &[(i32, i32)], span: Span<'_>) -> Option<(i32, i32)> {
    let lats = || ring.iter().map(|p| p.0);
    let lons = || ring.iter().map(|p| p.1);
    span(
        e7_to_deg(lats().min()?) - SUA_BOX_MARGIN_DEG,
        e7_to_deg(lats().max()?) + SUA_BOX_MARGIN_DEG,
        e7_to_deg(lons().min()?) - SUA_BOX_MARGIN_DEG,
        e7_to_deg(lons().max()?) + SUA_BOX_MARGIN_DEG,
    )
}

/// A restriction as a volume; `None` when the probe cannot test it: its ceiling is above ground
/// and no terrain is held under it.
fn volume_of(area: &SuaArea, span: Span<'_>) -> Option<SuaVolume> {
    let ring = area.rings.first()?;
    let (floor_msl_ft, ceiling_msl_ft, above) = bands(area.limits.as_ref()?.at);
    let terrain_ft = match above {
        Some(_) => Some(under(ring, span)?),
        None => None,
    };
    Some(SuaVolume {
        designation: crate::sua::id_text(&area.id),
        area: build_area_e7(&[ring], 0.0).ok()?,
        floor_msl_ft,
        ceiling_msl_ft,
        agl: AglLimits {
            floor_ft: None,
            ceiling_ft: above,
            terrain_ft,
        },
        schedule: SuaSchedule::Continuous,
        sua_id: Some(area.id),
        controller: None,
    })
}

/// Whether a volume is still the area: the same outline between the same altitudes.
fn follows(volume: &SuaVolume, area: &SuaArea) -> bool {
    let held = (
        volume.floor_msl_ft,
        volume.ceiling_msl_ft,
        volume.agl.ceiling_ft,
    );
    let e7 = oa_airspace::core::geom::deg_to_e7;
    let outline = volume.area.rings.first().into_iter().flatten();
    let outline = outline.filter_map(|p| Some((e7(p.lat())?, e7(p.lon())?)));
    area.limits.as_ref().map(|l| bands(l.at)) == Some(held)
        && area.rings.first().is_some_and(|ring| {
            outline.clone().count() == ring.len() && outline.eq(ring.iter().copied())
        })
}

/// Makes the restrictions' volumes those of the run's restriction areas, after the model's.
fn follow(volumes: &mut Vec<SuaVolume>, set: &SuaSet, span: Span<'_>) {
    volumes.retain(|volume| match volume.sua_id.filter(is_restriction) {
        None => true,
        Some(id) => set.find(&id).is_some_and(|area| follows(volume, area)),
    });
    for area in set.areas().iter().filter(|a| is_restriction(&a.id)) {
        let held = volumes.iter().any(|v| v.sua_id == Some(area.id));
        if !held && volumes.len() < MAX_PROBE_SUA_VOLUMES {
            volumes.extend(volume_of(area, span));
        }
    }
    // By name, so that a session that goes on from a state lists what the one before it did.
    volumes.sort_by_key(|volume| volume.sua_id.filter(is_restriction));
}

/// Brings the probe's volumes to the areas: the restrictions that hold are volumes of it, and the
/// volumes of each area whose status was set (by the area file, a notice or a command) take it,
/// the rest keep their source schedule.
pub(super) fn apply_sua_statuses(runtime: &mut RegionalRuntime) {
    let Some(set) = surveillance::surveillance_sua(&runtime.surveillance) else {
        return;
    };
    // Only a notice folder makes restrictions.
    if set.notam.dir.is_some() {
        let msaw = surveillance::surveillance_msaw(&runtime.surveillance);
        follow(
            &mut runtime.sua_volumes,
            set,
            &|south, north, west, east| {
                let service = msaw?;
                crate::msaw_bridge::regional_msaw_terrain_span(service, (south, north, west, east))
            },
        );
    }
    for volume in &mut runtime.sua_volumes {
        let held = volume
            .sua_id
            .and_then(|id| set.find(&id))
            .filter(|area| area.explicit)
            .map(|area| area.status);
        volume.set_controller(held);
    }
}

/// A special use area's row of the list: its name and status, and for a restriction its limits as
/// the notice states them and whether the probe does not test it.
pub(super) fn row_text(runtime: &RegionalRuntime, area: &SuaArea) -> String {
    let mut text = format!("{} {}", crate::sua::id_text(&area.id), area.status.word());
    if let Some(limits) = &area.limits {
        text.push(' ');
        text.push_str(&limits.stated);
        if !runtime
            .sua_volumes
            .iter()
            .any(|v| v.sua_id == Some(area.id))
        {
            text.push_str(" NOT PROBED");
        }
    }
    text
}

#[cfg(test)]
#[path = "restrictions_tests.rs"]
mod tests;
