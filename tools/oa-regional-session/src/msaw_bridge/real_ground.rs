//! The terrain warning of the measuring load over real ground (row w2-65): its synthetic settings and
//! weather, with the floors the session's own provider reads from 3DEP tiles. Shell (B3).

use super::{
    regional_msaw_synthetic_for_allowance, synthetic_floor, CycleError, CycleErrorKind,
    FloorSample, Floors, RegionalMsaw,
};
use crate::msaw_provider::floors::TerrainPrep;
use crate::msaw_provider::regional::RegionalDataLimits;
use crate::runtime::RegionalRuntime;
use crate::stage_clock::{self, Stage};
use std::path::Path;

/// [`regional_msaw_synthetic_for_allowance`] over the tiles of `dir` in place of the flat terrain. The
/// tiles are read here, within the session's own limits: a tile past them is refused and counted.
fn over_terrain(
    dir: &Path,
    max_rows: usize,
    open_allowance: usize,
    max_cycles: usize,
) -> Result<(RegionalMsaw, TerrainPrep), String> {
    oa_sealed::refuse(dir)?;
    if !dir.is_dir() {
        return Err(format!(
            "{}: terrain path is not a directory",
            dir.display()
        ));
    }
    let mut service = regional_msaw_synthetic_for_allowance(max_rows, open_allowance, max_cycles)?;
    let mut floors = Floors::new(Some(dir.to_path_buf()), None, None);
    floors.set_terrain_limits(RegionalDataLimits::default().terrain());
    floors.set_corridors(&service.settings.msaw);
    let prep = floors.prepare_terrain()?;
    service.terrain_tiles_not_loaded = floors.refused_tiles().len() as u64;
    service.floors = Some(floors);
    // The floors are looked up, not made up.
    service.synthetic = false;
    Ok((service, prep))
}

/// Attaches [`over_terrain`], sized as `regional_enable_synthetic_msaw` sizes the flat one.
pub(crate) fn regional_enable_msaw_over_terrain(
    runtime: &mut RegionalRuntime,
    dir: &Path,
) -> Result<TerrainPrep, String> {
    let allowance = crate::runtime::available_msaw_marker_rows(runtime)?;
    let (service, prep) = over_terrain(
        dir,
        runtime.profile.surveillance.max_tracks,
        allowance,
        runtime.profile.surveillance.max_frames,
    )?;
    crate::runtime::regional_attach_msaw(runtime, service)?;
    Ok(prep)
}

/// Puts the floor of every point the core planned into `samples`, timed as a stage of its own.
pub(super) fn floor_samples(
    points: &[oa_msaw::SamplePoint],
    synthetic: bool,
    floors: &mut Option<Floors>,
    samples: &mut Vec<FloorSample>,
) -> Result<(), CycleError> {
    stage_clock::timed(Stage::TerrainLookup, || {
        for point in points {
            let sample = if synthetic {
                synthetic_floor(point)
            } else {
                floors
                    .as_mut()
                    .ok_or((
                        CycleErrorKind::Floor,
                        "MSAW floor service absent".to_owned(),
                    ))?
                    .floor_at(point)
                    .map_err(|error| (CycleErrorKind::Floor, error))?
            };
            samples.push(sample);
        }
        Ok(())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::msaw_provider::floors::tests::tile_dir;

    // Derivation: a tile of 100 m ground, which is 328.08 ft and reads 329 rounded up. A point over it has
    // that floor, where the flat terrain has none there, and the lookup is charged to its own stage.
    // REQ: OA-REG-070
    #[test]
    fn the_load_over_a_tile_reads_its_ground_and_times_the_lookup() {
        let dir = tile_dir("real-ground", 100.0, None);
        let (mut service, prep) = over_terrain(&dir, 8, 8, 8).unwrap();
        assert_eq!((prep.listed, prep.loaded, prep.refused), (1, 1, 0));
        let point = oa_msaw::SamplePoint {
            lat_e7: 305_000_000,
            lon_e7: -885_000_000,
            radius_m: 50.0,
            track_deg: -1,
        };
        stage_clock::set_enabled(true);
        floor_samples(
            &[point],
            service.synthetic,
            &mut service.floors,
            &mut service.samples,
        )
        .unwrap();
        let spent = stage_clock::take();
        stage_clock::set_enabled(false);
        assert_eq!(service.samples[0].terrain_ft, 329);
        assert_eq!(synthetic_floor(&point).terrain_ft, oa_msaw::FLOOR_NONE);
        assert!(spent[stage_clock::stage_index(Stage::TerrainLookup)] > 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
