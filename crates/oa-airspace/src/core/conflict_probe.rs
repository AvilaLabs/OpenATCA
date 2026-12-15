//! Bounded, pure active-volume query over shared trajectory knots (OA-ENC-023).

use super::geom::{
    area_edge_count, area_edge_distance_over_e7, area_inside_e7, distance_e7, interpolate_e7, Area,
    DEG_PER_E7,
};

pub const SUA_KNOTS: usize = 553;
pub const SUA_HORIZON_MS: i64 = 1_200_000;
pub const MAX_SUA_PROBE_EDGES: usize = 4_096;
/// Up to three clipped segment intervals add at most three subdivision points, plus one endpoint.
pub const MAX_SUA_PROBE_POINTS: usize = SUA_KNOTS + 4;
/// Containment and edge-distance each scan no more than the fixed edge budget per query.
pub const MAX_SUA_EDGE_WORK: usize = 2 * MAX_SUA_PROBE_POINTS * MAX_SUA_PROBE_EDGES;
pub const SUA_SUBSTEP_MS: i64 = 30_000;
/// E7 coordinates are centimetre-scale locally; avoid interpreting a boundary-quantized point
/// as an unambiguous interior entry.
pub const SUA_BOUNDARY_AMBIGUITY_M: f64 = 0.02;
pub const NO_SUA_ENTRY_MS: i64 = i64::MIN;
/// Degrees added around an area's box before a path's segments are tested against it, so that the
/// bulge of the geodesic between two knots (at most 30 s of flight, a few metres) and the rounding
/// of the E7 positions are inside the box a point of the path is tested against.
pub const SUA_BOX_MARGIN_DEG: f64 = 0.05;
/// A longitude past this (E7 degrees) is never skipped on the box test: near the antimeridian a span
/// of longitudes may wrap. A latitude past 90 degrees is for the geometry to refuse; it needs no
/// guard of its own, as the poleward limit of the margin (70 degrees) is passed by it first.
const SKIP_MAX_LON_E7: u32 = 1_790_000_000;

/// [`area_edge_distance_over_e7`] of a position, `None` when the distance cannot be found.
fn edge_over(
    area: &Area,
    (lat_e7, lon_e7): (i32, i32),
    limit_m: f64,
    known: &mut Option<f64>,
) -> Option<bool> {
    area_edge_distance_over_e7(area, lat_e7, lon_e7, limit_m, known).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SuaStatus {
    Clear = 0,
    Entry = 1,
    Unavailable = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SuaRefusal {
    None = 0,
    UnknownSchedule = 1,
    InvalidWindow = 2,
    UnknownAltitude = 3,
    GeometryTooLarge = 4,
    InvalidPosition = 5,
    UnsampledPossibleEntry = 6,
    /// A limit above the ground whose MSL interval (the terrain under the volume spans many feet)
    /// holds a laterally inside sample's altitude, or leaves a step uncertified: neither entry nor
    /// clear can be said.
    AglBandAmbiguous = 7,
}

/// Plain SoA trajectory view; samples include 30-second times and route vertices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct SuaTrajectoryKnots {
    pub state_ms: i64,
    pub sample_count: u16,
    pub reserved_sample_count: [u8; 6],
    pub time_ms: [i64; SUA_KNOTS],
    pub lat_e7: [i32; SUA_KNOTS],
    pub lon_e7: [i32; SUA_KNOTS],
    pub altitude_msl_ft: [i32; SUA_KNOTS],
}
const _: () = assert!(core::mem::size_of::<SuaTrajectoryKnots>() == 11_080);

/// Bounded result with explicit refusal. `entry_ms` is the first detected interpolated point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct SuaProbeResult {
    pub status: SuaStatus,
    pub refusal: SuaRefusal,
    pub reserved: [u8; 6],
    pub entry_ms: i64,
}
const _: () = assert!(core::mem::size_of::<SuaProbeResult>() == 16);

fn unavailable(refusal: SuaRefusal) -> SuaProbeResult {
    SuaProbeResult {
        status: SuaStatus::Unavailable,
        refusal,
        reserved: [0; 6],
        entry_ms: NO_SUA_ENTRY_MS,
    }
}

/// The floor and ceiling a volume's bounds give, in MSL feet, each as an interval: a limit above
/// the ground is the terrain under the volume added to it, from its lowest to its highest, and a
/// limit in MSL is an interval of no width. A floor on the ground is below every track and an
/// unlimited ceiling above every track (known bounds, not unknown ones). `None` when a bound is
/// not known (`ALT_NONE`, `ALT_UNKNOWN`, at either end), a floor is unlimited or a ceiling on the
/// ground (no volume has them), or the floor is surely above the ceiling (its low end above the
/// ceiling's high end); the sentinels are tested before the two are compared, so a floor above an
/// unknown ceiling is an unknown altitude and not a comparison.
fn bound_ft(floor: (i32, i32), ceiling: (i32, i32)) -> Option<((i32, i32), (i32, i32))> {
    use crate::core::model::{ALT_GROUND, ALT_NONE, ALT_UNKNOWN, ALT_UNLIMITED};
    let floor_end = |feet: i32| match feet {
        ALT_NONE | ALT_UNKNOWN | ALT_UNLIMITED => None,
        ALT_GROUND => Some(i32::MIN),
        feet => Some(feet),
    };
    let ceiling_end = |feet: i32| match feet {
        ALT_NONE | ALT_UNKNOWN | ALT_GROUND => None,
        ALT_UNLIMITED => Some(i32::MAX),
        feet => Some(feet),
    };
    let floor = (floor_end(floor.0)?, floor_end(floor.1)?);
    let ceiling = (ceiling_end(ceiling.0)?, ceiling_end(ceiling.1)?);
    (floor.0 <= ceiling.1).then_some((floor, ceiling))
}

/// What can make `probe_sua` give anything but `Clear` is the position of a sample (inside the
/// area, or within [`SUA_BOUNDARY_AMBIGUITY_M`] of an edge, or a step as long as the distance to
/// an edge); it takes no track uncertainty (the r95 of a pair test is not an argument), and a
/// lateral buffer is in the area's own box. So the lateral reach of a result is the segment's
/// length plus the margin, and the margin is converted to longitude at the poleward latitude of
/// the segment and the area, not at the equator.
/// True when every segment of the first `count` knots is clear of the area's box by more than the
/// segment's own length and [`SUA_BOX_MARGIN_DEG`]: no sample of it is inside the area, none is
/// within the boundary ambiguity of an edge, and no step between two samples is as long as the
/// distance to an edge, so the geometry would certify every step clear. False for an area with no
/// box, and for a path with a position that is not valid, near the antimeridian or poleward of
/// 70 degrees: the geometry decides those.
fn path_misses_area(trajectory: &SuaTrajectoryKnots, count: usize, area: &Area) -> bool {
    /// Metres of a degree of latitude at the least, and of a segment's length per degree at the most.
    const MIN_M_PER_DEG: f64 = 110_000.0;
    const MAX_M_PER_DEG: f64 = 112_000.0;
    const MAX_LAT_DEG: f64 = 70.0;
    let Some(bbox) = area.bbox else {
        return false;
    };
    let (Some(lats), Some(lons)) = (
        trajectory.lat_e7.get(..count),
        trajectory.lon_e7.get(..count),
    ) else {
        return false;
    };
    if lons.iter().any(|lon| lon.unsigned_abs() > SKIP_MAX_LON_E7) {
        return false;
    }
    let area_lat = oa_math::max_f64(bbox.min_lat.abs(), bbox.max_lat.abs());
    let degrees = |value: i32| f64::from(value) * DEG_PER_E7;
    lats.iter()
        .zip(lats.iter().skip(1))
        .zip(lons.iter().zip(lons.iter().skip(1)))
        .all(|((&lat0, &lat1), (&lon0, &lon1))| {
            let (lat_a, lat_b) = (degrees(lat0), degrees(lat1));
            let (lon_a, lon_b) = (degrees(lon0), degrees(lon1));
            let reach = oa_math::max_f64(area_lat, oa_math::max_f64(lat_a.abs(), lat_b.abs()));
            let length_deg =
                oa_ieee::sqrt(oa_math::powi(lat_b - lat_a, 2) + oa_math::powi(lon_b - lon_a, 2));
            let lat_margin = SUA_BOX_MARGIN_DEG + length_deg * MAX_M_PER_DEG / MIN_M_PER_DEG;
            // A degree of longitude is shorter by the cosine of the latitude, so the same distance
            // is more degrees of it; the latitude is the poleward one of the path and the area,
            // widened by the margin.
            if reach + lat_margin > MAX_LAT_DEG {
                return false;
            }
            let lon_margin = lat_margin / oa_math::cos((reach + lat_margin).to_radians());
            lat_a.max(lat_b) < bbox.min_lat - lat_margin
                || lat_a.min(lat_b) > bbox.max_lat + lat_margin
                || lon_a.max(lon_b) < bbox.min_lon - lon_margin
                || lon_a.min(lon_b) > bbox.max_lon + lon_margin
        })
}

/// Query a caller-supplied active schedule and MSL altitude band against bounded geometry.
/// The complete 20-minute horizon is required. Between shared predictor knots, position follows
/// the geodesic connecting those emitted knots and altitude is linearly interpolated. Subdivision
/// finds interior entries; boundary-quantized or otherwise unresolved points return unavailable.
pub fn probe_sua(
    trajectory: &SuaTrajectoryKnots,
    area: &Area,
    schedule_known: bool,
    active_start_ms: i64,
    active_end_ms: i64,
    floor_msl_ft: i32,
    ceiling_msl_ft: i32,
) -> SuaProbeResult {
    probe_sua_bands(
        trajectory,
        area,
        (schedule_known, active_start_ms, active_end_ms),
        (floor_msl_ft, floor_msl_ft),
        (ceiling_msl_ft, ceiling_msl_ft),
    )
}

/// [`probe_sua`] with each limit an interval of MSL feet (low end, high end), as a limit above
/// the ground is when the terrain under the volume is not one height. A sample below the floor's
/// low end or above the ceiling's high end is outside the band; one at or above the floor's high
/// end and at or below the ceiling's low end, and inside the area, is an entry; a laterally inside
/// sample between the two is `AglBandAmbiguous`, and so is a step the geometry cannot certify
/// when a sample of the path is in the ambiguous part of the band. With intervals of no width this
/// is `probe_sua`.
pub fn probe_sua_bands(
    trajectory: &SuaTrajectoryKnots,
    area: &Area,
    (schedule_known, active_start_ms, active_end_ms): (bool, i64, i64),
    floor: (i32, i32),
    ceiling: (i32, i32),
) -> SuaProbeResult {
    probe_sua_with(
        true,
        trajectory,
        area,
        (schedule_known, active_start_ms, active_end_ms),
        (floor, ceiling),
        &mut 0,
    )
}

/// [`probe_sua`], and with `skip` false the path that tests every sample against the geometry,
/// kept so a test can prove that skipping a flight wholly above or below the band changes nothing.
/// `tested` counts the samples whose geometry was tested, which the result alone cannot say.
fn probe_sua_with(
    skip: bool,
    trajectory: &SuaTrajectoryKnots,
    area: &Area,
    (schedule_known, active_start_ms, active_end_ms): (bool, i64, i64),
    (floor_ft, ceiling_ft): ((i32, i32), (i32, i32)),
    tested: &mut usize,
) -> SuaProbeResult {
    if !schedule_known {
        return unavailable(SuaRefusal::UnknownSchedule);
    }
    if active_start_ms >= active_end_ms {
        return unavailable(SuaRefusal::InvalidWindow);
    }
    let count = usize::from(trajectory.sample_count);
    if trajectory.reserved_sample_count != [0; 6] || !(2..=SUA_KNOTS).contains(&count) {
        return unavailable(SuaRefusal::InvalidWindow);
    }
    // A path none of whose segments is near the volume is clear whatever its altitude, and whatever
    // the volume's altitude bounds: a result other than `Clear` needs a sample inside the area or
    // within the boundary ambiguity of an edge, or a step as long as its distance to an edge
    // (`path_misses_area` leaves out none of those), and an altitude that is unknown only decides
    // between entry and clear for such a sample. So the altitude refusals below are for the paths
    // that are near. The refusals above (schedule, window) come first, and the ones after (the
    // geometry, the times) are kept for every path, as before.
    let misses_area = skip && path_misses_area(trajectory, count, area);
    let (floor, ceiling) = match bound_ft(floor_ft, ceiling_ft) {
        Some(bounds) => bounds,
        // Never read: a path that misses the area returns clear before any geometry is tested.
        None if misses_area => ((i32::MAX, i32::MAX), (i32::MIN, i32::MIN)),
        None => return unavailable(SuaRefusal::UnknownAltitude),
    };
    if !misses_area
        && trajectory
            .altitude_msl_ft
            .get(..count)
            .is_none_or(|values| values.contains(&i32::MIN))
    {
        return unavailable(SuaRefusal::UnknownAltitude);
    }
    let edge_count = area_edge_count(area);
    let Some(edge_work) = edge_count.checked_mul(2 * MAX_SUA_PROBE_POINTS) else {
        return unavailable(SuaRefusal::GeometryTooLarge);
    };
    if edge_count > MAX_SUA_PROBE_EDGES || edge_work > MAX_SUA_EDGE_WORK {
        return unavailable(SuaRefusal::GeometryTooLarge);
    }
    let Some(times) = trajectory.time_ms.get(..count) else {
        return unavailable(SuaRefusal::InvalidWindow);
    };
    let Some(horizon_start) = times.first().copied() else {
        return unavailable(SuaRefusal::InvalidWindow);
    };
    if horizon_start != trajectory.state_ms
        || times
            .last()
            .and_then(|last| last.checked_sub(trajectory.state_ms))
            .is_none_or(|span| span != SUA_HORIZON_MS)
        || times
            .windows(2)
            .any(|pair| match (pair.first(), pair.get(1)) {
                (Some(a), Some(b)) => b
                    .checked_sub(*a)
                    .is_none_or(|gap| !(1..=SUA_SUBSTEP_MS).contains(&gap)),
                _ => true,
            })
    {
        return unavailable(SuaRefusal::InvalidWindow);
    }
    let Some(horizon_end) = horizon_start.checked_add(SUA_HORIZON_MS) else {
        return unavailable(SuaRefusal::InvalidWindow);
    };
    if active_end_ms <= horizon_start || active_start_ms >= horizon_end {
        return SuaProbeResult {
            status: SuaStatus::Clear,
            refusal: SuaRefusal::None,
            reserved: [0; 6],
            entry_ms: NO_SUA_ENTRY_MS,
        };
    }
    // A path wholly below the floor or wholly above the ceiling never enters the volume, and every
    // step of it is certified clear by its altitude alone (a position between two knots is at an
    // altitude between theirs), so the geometry is not tested. The refusals above are the
    // volume's and the window's, and are given first as before.
    if skip {
        let band = trajectory.altitude_msl_ft.get(..count).map(|values| {
            values.iter().fold((i32::MAX, i32::MIN), |(low, high), &v| {
                (low.min(v), high.max(v))
            })
        });
        if band.is_some_and(|(low, high)| high < floor.0 || low > ceiling.1) {
            return SuaProbeResult {
                status: SuaStatus::Clear,
                refusal: SuaRefusal::None,
                reserved: [0; 6],
                entry_ms: NO_SUA_ENTRY_MS,
            };
        }
    }
    // The path is near no part of the volume (see above): every step of it is clear, and the
    // geometry is not tested for it. Whole-path boxes are wide for a long climbing or turning
    // flight; each segment's is a few kilometres.
    if misses_area {
        return SuaProbeResult {
            status: SuaStatus::Clear,
            refusal: SuaRefusal::None,
            reserved: [0; 6],
            entry_ms: NO_SUA_ENTRY_MS,
        };
    }
    let mut all_active_segments_certified = true;
    // A sample of the path in the part of a band that is not certain: the answer can then rest on
    // the band. A sample inside the area at such an altitude leaves the steps to and from it
    // uncertified (the geometry does not put it outside and the altitude is not outside), so the
    // last test below is `AglBandAmbiguous` for it as well, after the entry a later sample may give.
    let mut ambiguous_altitude = false;
    let mut previous: Option<(i64, i32, i32, i32, bool, Option<f64>)> = None;
    for index in 0..(count - 1) {
        let (
            Some(&t0),
            Some(&t1),
            Some(&lat0),
            Some(&lon0),
            Some(&lat1),
            Some(&lon1),
            Some(&alt0),
            Some(&alt1),
        ) = (
            trajectory.time_ms.get(index),
            trajectory.time_ms.get(index + 1),
            trajectory.lat_e7.get(index),
            trajectory.lon_e7.get(index),
            trajectory.lat_e7.get(index + 1),
            trajectory.lon_e7.get(index + 1),
            trajectory.altitude_msl_ft.get(index),
            trajectory.altitude_msl_ft.get(index + 1),
        )
        else {
            return unavailable(SuaRefusal::InvalidPosition);
        };
        let start = t0.max(active_start_ms);
        let end = t1.min(active_end_ms);
        if start >= end {
            continue;
        }
        let segment_duration = t1 - t0;
        let active_duration = end - start;
        let subdivisions = ((active_duration + SUA_SUBSTEP_MS - 1) / SUA_SUBSTEP_MS).max(1);
        for sample_index in 0..=subdivisions {
            let elapsed = active_duration * sample_index / subdivisions;
            let time = start + elapsed;
            let fraction = (time - t0) as f64 / segment_duration as f64;
            let (lat, lon) = match interpolate_e7(lat0, lon0, lat1, lon1, fraction) {
                Ok(value) => value,
                Err(_) => return unavailable(SuaRefusal::InvalidPosition),
            };
            let altitude_value =
                oa_ieee::round(f64::from(alt0) + (f64::from(alt1) - f64::from(alt0)) * fraction);
            if !altitude_value.is_finite()
                || altitude_value < f64::from(i32::MIN)
                || altitude_value > f64::from(i32::MAX)
            {
                return unavailable(SuaRefusal::UnknownAltitude);
            }
            let altitude = altitude_value as i32;
            if previous.is_some_and(|(prior_time, ..)| prior_time == time) {
                continue;
            }
            *tested = tested.saturating_add(1);
            let inside = match area_inside_e7(area, lat, lon) {
                Ok(value) => value,
                Err(_) => return unavailable(SuaRefusal::InvalidPosition),
            };
            // The exact distance of this sample to the nearest edge, once one test needs it: most
            // are decided by the estimate alone (`area_edge_distance_over_e7`).
            let mut known = None;
            let outside_band = altitude < floor.0 || altitude > ceiling.1;
            let surely_inside_band = altitude >= floor.1 && altitude <= ceiling.0;
            if !outside_band && !surely_inside_band {
                ambiguous_altitude = true;
            }
            if time < active_end_ms && surely_inside_band && inside {
                let Some(over) = edge_over(area, (lat, lon), SUA_BOUNDARY_AMBIGUITY_M, &mut known)
                else {
                    return unavailable(SuaRefusal::InvalidPosition);
                };
                if !over {
                    return unavailable(SuaRefusal::UnsampledPossibleEntry);
                }
                return SuaProbeResult {
                    status: SuaStatus::Entry,
                    refusal: SuaRefusal::None,
                    reserved: [0; 6],
                    entry_ms: time,
                };
            }
            if let Some((prior_time, prior_lat, prior_lon, prior_alt, prior_inside, prior_known)) =
                previous.as_mut()
            {
                let movement = match distance_e7(*prior_lat, *prior_lon, lat, lon) {
                    Ok(value) => value,
                    Err(_) => return unavailable(SuaRefusal::InvalidPosition),
                };
                let altitude_outside_same_side = (*prior_alt < floor.0 && altitude < floor.0)
                    || (*prior_alt > ceiling.1 && altitude > ceiling.1);
                if time <= active_end_ms
                    && *prior_time < active_end_ms
                    && !altitude_outside_same_side
                {
                    // Both ends of the step are outside the area and each farther from every edge
                    // than the step is long. The earlier end is asked first and the other only if
                    // it is over: what is not over the step's length decides nothing more.
                    let geometry_outside_for_interval = !*prior_inside
                        && !inside
                        && match edge_over(area, (*prior_lat, *prior_lon), movement, prior_known) {
                            None => return unavailable(SuaRefusal::InvalidPosition),
                            Some(false) => false,
                            Some(true) => match edge_over(area, (lat, lon), movement, &mut known) {
                                None => return unavailable(SuaRefusal::InvalidPosition),
                                Some(over) => over,
                            },
                        };
                    if !geometry_outside_for_interval {
                        all_active_segments_certified = false;
                    }
                }
            }
            previous = Some((time, lat, lon, altitude, inside, known));
        }
    }
    if all_active_segments_certified {
        SuaProbeResult {
            status: SuaStatus::Clear,
            refusal: SuaRefusal::None,
            reserved: [0; 6],
            entry_ms: NO_SUA_ENTRY_MS,
        }
    } else if ambiguous_altitude {
        unavailable(SuaRefusal::AglBandAmbiguous)
    } else {
        unavailable(SuaRefusal::UnsampledPossibleEntry)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::core::geom::build_area_e7;

    /// Forty-one knots 30 s apart from `state_ms` 0, on a line through (lat 410_000_000, lon from
    /// `lon0` by `step`), at the altitudes of `alt`.
    fn knots(lon0: i32, step: i32, alt: impl Fn(usize) -> i32) -> SuaTrajectoryKnots {
        let mut out = SuaTrajectoryKnots {
            state_ms: 0,
            sample_count: 41,
            reserved_sample_count: [0; 6],
            time_ms: [0; SUA_KNOTS],
            lat_e7: [0; SUA_KNOTS],
            lon_e7: [0; SUA_KNOTS],
            altitude_msl_ft: [0; SUA_KNOTS],
        };
        for i in 0..41 {
            out.time_ms[i] = i as i64 * SUA_SUBSTEP_MS;
            out.lat_e7[i] = 410_000_000;
            out.lon_e7[i] = lon0 + step * i as i32;
            out.altitude_msl_ft[i] = alt(i);
        }
        out
    }

    // Kills mutation: skip a path that is not wholly outside the band (`<` for `<=`, `||` for
    // `&&`, the floor for the ceiling), or give a result that differs from testing every sample.
    // The result of `||` made `&&` is the same, a path that is skipped is clear and a path that is
    // tested but never enters is clear, so the samples tested are counted (`tested`).
    // REQ: OA-REG-073
    #[test]
    fn a_path_wholly_above_or_below_the_band_gives_the_result_of_testing_every_sample() {
        // A box of about 0.2 degrees around (41.0, -87.0); one path crosses it, one stays west.
        let ring: &[(i32, i32)] = &[
            (409_000_000, -871_000_000),
            (409_000_000, -869_000_000),
            (411_000_000, -869_000_000),
            (411_000_000, -871_000_000),
        ];
        let area = build_area_e7(&[ring], 0.0).unwrap();
        let (floor, ceiling) = (5_000, 10_000);
        let cases: [(&str, SuaTrajectoryKnots, bool); 8] = [
            (
                "below, crossing",
                knots(-872_000_000, 100_000, |_| 4_999),
                true,
            ),
            (
                "above, crossing",
                knots(-872_000_000, 100_000, |_| 10_001),
                true,
            ),
            (
                "in band, crossing",
                knots(-872_000_000, 100_000, |_| 7_000),
                false,
            ),
            (
                "at the floor",
                knots(-872_000_000, 100_000, |_| 5_000),
                false,
            ),
            (
                "at the ceiling",
                knots(-872_000_000, 100_000, |_| 10_000),
                false,
            ),
            (
                "climbs through, crossing",
                knots(-872_000_000, 100_000, |i| 4_000 + 200 * i as i32),
                false,
            ),
            ("below, clear", knots(-871_400_000, 0, |_| 100), true),
            ("in band, clear", knots(-871_400_000, 0, |_| 7_000), false),
        ];
        for (name, path, skipped) in cases {
            let counted = |skip, tested: &mut usize| {
                probe_sua_with(
                    skip,
                    &path,
                    &area,
                    (true, 0, SUA_HORIZON_MS),
                    ((floor, floor), (ceiling, ceiling)),
                    tested,
                )
            };
            let with = |skip| counted(skip, &mut 0);
            assert_eq!(with(true), with(false), "{name}");
            if skipped {
                assert_eq!(with(true).status, SuaStatus::Clear, "{name}");
            }
            // The skip is seen by the samples whose geometry was tested: none for a skipped path,
            // some for the others (the unskipped run tests every one).
            let mut tested = 0;
            counted(true, &mut tested);
            assert_eq!(tested == 0, skipped, "{name}: {tested} samples tested");
        }
        // The crossing path in the band does enter, so the skip is not hiding every entry.
        let entry = knots(-872_000_000, 100_000, |_| 7_000);
        let result = probe_sua(&entry, &area, true, 0, SUA_HORIZON_MS, floor, ceiling);
        assert_eq!(result.status, SuaStatus::Entry);
    }
    /// Forty-one knots 30 s apart whose position is `place(i)` (E7 latitude, longitude), at 7,000 ft.
    fn knots_by(place: impl Fn(usize) -> (i32, i32)) -> SuaTrajectoryKnots {
        let mut out = knots(0, 0, |_| 7_000);
        for i in 0..41 {
            (out.lat_e7[i], out.lon_e7[i]) = place(i);
        }
        out
    }

    // Derivation: the area's box is the ring's, 40.9 to 41.1 N and 87.1 to 86.9 W, with 0.01 degree
    // added each side (no buffer): 40.89 to 41.11 N, 87.11 to 86.89 W. A segment is left out when
    // its own box is clear of that by more than `SUA_BOX_MARGIN_DEG` (0.05) and its own length
    // (the geometry gives up on a step as long as the distance to an edge). A path at 41.17 N that
    // moves 0.001 degree a step is 0.06 clear, over the 0.05 margin and the 0.0011 of length, and
    // is left out; one at 41.15 N is 0.04 clear and is not. One at 41.17 N that moves 0.1 degree a
    // step has a length of 0.1, so a clear of 0.06 is not enough and it is tested (the geometry
    // gives `UnsampledPossibleEntry` for it, the result the skip must not change); at 41.40 N it is
    // clear by more than 0.05 + 0.1 and is left out. An L of two legs, the first along 41.5 N from
    // 88 W to 86 W and the second down 86 W to 40.0 N, has a whole box that holds the area, but no
    // segment of it is near. A path with a latitude past 90 degrees, or a longitude past 179, is
    // for the geometry to refuse or decide, and is never left out. In every case the result is the
    // one from testing every sample, and the samples tested are none when the path is left out and
    // as many as the unskipped path's (up to its refusal) when it is not.
    //
    // Kills mutation: the margin dropped or taken the wrong way (`-` for `+`), the length left out
    // of the margin, a comparison made `<=`/`>=`, `all` made `any` (one far segment would leave
    // out a path that crosses the area), the guard of positions removed.
    // REQ: OA-REG-073
    #[test]
    fn a_path_none_of_whose_segments_is_near_the_volume_gives_the_result_of_testing_every_sample() {
        let ring: &[(i32, i32)] = &[
            (409_000_000, -871_000_000),
            (409_000_000, -869_000_000),
            (411_000_000, -869_000_000),
            (411_000_000, -871_000_000),
        ];
        let area = build_area_e7(&[ring], 0.0).unwrap();
        // Along a latitude, `step` E7 degrees of longitude each knot.
        let along = |lat: i32, step: i32| {
            // A fast path starts west of the area and crosses its longitudes; a slow one sits over it.
            let start = if step > 100_000 {
                -880_000_000
            } else {
                -870_000_000
            };
            knots_by(move |i| (lat, start + step * i as i32))
        };
        let l_shape = knots_by(|i| {
            if i <= 20 {
                (415_000_000, -880_000_000 + 1_000_000 * i as i32)
            } else {
                (415_000_000 - 750_000 * (i as i32 - 20), -860_000_000)
            }
        });
        let cases: [(&str, SuaTrajectoryKnots, bool); 11] = [
            ("crossing", along(410_000_000, 1_000_000), false),
            ("0.06 clear, slow", along(411_700_000, 10_000), true),
            ("0.04 clear, slow", along(411_500_000, 10_000), false),
            ("0.06 clear, south, slow", along(408_300_000, 10_000), true),
            ("0.06 clear, fast", along(411_700_000, 1_000_000), false),
            ("0.29 clear, fast", along(414_000_000, 1_000_000), true),
            ("an L past the corner", l_shape, true),
            (
                "latitude past 90",
                knots_by(|i| (910_000_000, -880_000_000 + 1_000_000 * i as i32)),
                false,
            ),
            (
                "near the antimeridian",
                knots_by(|i| (410_000_000, 1_795_000_000 + 1_000 * i as i32)),
                false,
            ),
            (
                "wholly west",
                knots_by(|i| (410_000_000, -950_000_000 + 1_000 * i as i32)),
                true,
            ),
            (
                "wholly poleward of 70",
                knots_by(|i| (800_000_000, -871_000_000 + 1_000 * i as i32)),
                false,
            ),
        ];
        for (name, path, skipped) in cases {
            let counted = |skip, tested: &mut usize| {
                probe_sua_with(
                    skip,
                    &path,
                    &area,
                    (true, 0, SUA_HORIZON_MS),
                    ((5_000, 5_000), (10_000, 10_000)),
                    tested,
                )
            };
            let (mut tested, mut every) = (0, 0);
            let with = counted(true, &mut tested);
            assert_eq!(with, counted(false, &mut every), "{name}");
            // A path that is not left out is tested as the unskipped one is, to its refusal if any.
            assert_eq!(tested, if skipped { 0 } else { every }, "{name}");
            if skipped {
                assert_eq!(with.status, SuaStatus::Clear, "{name}");
                assert!(every > 0, "{name}: the unskipped path tested nothing");
            }
        }
        // The path that crosses the area enters it, so the skip is not hiding an entry.
        let mut tested = 0;
        let crossing = probe_sua_with(
            true,
            &along(410_000_000, 1_000_000),
            &area,
            (true, 0, SUA_HORIZON_MS),
            ((5_000, 5_000), (10_000, 10_000)),
            &mut tested,
        );
        assert_eq!(crossing.status, SuaStatus::Entry);
    }

    // Derivation: the area's box carries its own buffer, so a buffer of 5 km makes the box
    // 5,000 / 110,000 + 0.01 = 0.0555 degrees wider each way than the ring (41.1555 N at the top,
    // the ring ending at 41.1); a slow path 0.06 degrees past that (41.2155 N) is left out, one
    // 0.04 past it (41.1955 N) is not. `probe_sua` takes no r95, so the track's uncertainty cannot
    // move its result and the equality holds for any r95. A degree of longitude at 60 N is 0.4975
    // of one at the equator, so the margin of 0.05 degrees of latitude is about 0.1 of longitude: a
    // slow path 0.07 degrees of longitude past the box of a ring at 60 N is not left out and one
    // 0.13 past it is; at the equator's conversion both would be left out.
    //
    // Kills mutation: the buffer taken out of the box, the margin converted to longitude without
    // the cosine of the latitude, the latitude taken as the area's alone.
    // REQ: OA-REG-073
    #[test]
    fn a_buffered_area_and_a_high_latitude_volume_keep_the_margin_in_metres() {
        let ring = |lat: i32, lon: i32| -> Vec<(i32, i32)> {
            vec![
                (lat - 1_000_000, lon - 1_000_000),
                (lat - 1_000_000, lon + 1_000_000),
                (lat + 1_000_000, lon + 1_000_000),
                (lat + 1_000_000, lon - 1_000_000),
            ]
        };
        let low = ring(410_000_000, -870_000_000);
        let high = ring(600_000_000, -1_000_000_000);
        let buffered = build_area_e7(&[low.as_slice()], 5_000.0).unwrap();
        let north = build_area_e7(&[high.as_slice()], 0.0).unwrap();
        let slow = |lat: i32, lon: i32| knots_by(move |i| (lat, lon + 1_000 * i as i32));
        let cases: [(&str, &Area, SuaTrajectoryKnots, bool); 5] = [
            (
                "buffer, 0.06 past",
                &buffered,
                slow(412_155_000, -870_000_000),
                true,
            ),
            (
                "buffer, 0.04 past",
                &buffered,
                slow(411_955_000, -870_000_000),
                false,
            ),
            (
                "60 N, 0.07 of longitude past",
                &north,
                slow(600_000_000, -998_200_000),
                false,
            ),
            (
                "60 N, 0.13 of longitude past",
                &north,
                slow(600_000_000, -997_600_000),
                true,
            ),
            (
                "60 N, inside",
                &north,
                slow(600_000_000, -1_000_000_000),
                false,
            ),
        ];
        for (name, area, path, skipped) in cases {
            let counted = |skip, tested: &mut usize| {
                probe_sua_with(
                    skip,
                    &path,
                    area,
                    (true, 0, SUA_HORIZON_MS),
                    ((5_000, 5_000), (10_000, 10_000)),
                    tested,
                )
            };
            let (mut tested, mut every) = (0, 0);
            assert_eq!(
                counted(true, &mut tested),
                counted(false, &mut every),
                "{name}"
            );
            assert_eq!(tested, if skipped { 0 } else { every }, "{name}");
            assert!(every > 0, "{name}");
        }
    }

    fn crossing_path(alt: impl Fn(usize) -> i32) -> SuaTrajectoryKnots {
        knots(-872_000_000, 100_000, alt)
    }

    fn far_path(alt: impl Fn(usize) -> i32) -> SuaTrajectoryKnots {
        knots(-950_000_000, 1_000, alt)
    }

    fn box_area() -> Area {
        let ring: &[(i32, i32)] = &[
            (409_000_000, -871_000_000),
            (409_000_000, -869_000_000),
            (411_000_000, -869_000_000),
            (411_000_000, -871_000_000),
        ];
        build_area_e7(&[ring], 0.0).unwrap()
    }

    // Derivation: a floor on the ground is below every track and an unlimited ceiling above every
    // track, so a path inside the box at 100 ft enters a volume whose floor is the ground (and does
    // not enter one whose floor is 5,000 ft), and a path at 60,000 ft enters one whose ceiling is
    // unlimited (and not one that ends at 10,000 ft). Each result is that of a known band that holds
    // the path (floor -100,000 ft, ceiling 200,000 ft), and a floor that is unlimited or a ceiling on
    // the ground, which no volume has, is an unknown altitude.
    //
    // Kills mutation: the ground floor or the unlimited ceiling left as an unknown altitude, the
    // ground mapped to a floor above the track (`i32::MAX`), the unlimited ceiling to one below it.
    // REQ: OA-REG-073
    #[test]
    fn a_floor_on_the_ground_and_an_unlimited_ceiling_are_known_bounds() {
        use crate::core::model::{ALT_GROUND, ALT_UNLIMITED};
        let area = box_area();
        let at = |path: &SuaTrajectoryKnots, floor, ceiling| {
            probe_sua(path, &area, true, 0, SUA_HORIZON_MS, floor, ceiling)
        };
        let low = crossing_path(|_| 100);
        let high = crossing_path(|_| 60_000);
        assert_eq!(at(&low, ALT_GROUND, 10_000).status, SuaStatus::Entry);
        assert_eq!(at(&low, ALT_GROUND, 10_000), at(&low, -100_000, 10_000));
        assert_eq!(at(&low, 5_000, 10_000).status, SuaStatus::Clear);
        assert_eq!(at(&high, 5_000, ALT_UNLIMITED).status, SuaStatus::Entry);
        assert_eq!(at(&high, 5_000, ALT_UNLIMITED), at(&high, 5_000, 200_000));
        assert_eq!(at(&high, 5_000, 10_000).status, SuaStatus::Clear);
        assert_eq!(
            at(&low, ALT_GROUND, ALT_UNLIMITED),
            at(&low, -100_000, 200_000)
        );
        for (floor, ceiling) in [(ALT_UNLIMITED, 10_000), (0, ALT_GROUND)] {
            assert_eq!(
                at(&low, floor, ceiling).refusal,
                SuaRefusal::UnknownAltitude,
                "{floor} {ceiling}"
            );
        }
    }

    // Derivation: an unknown bound is tested before the two are compared: a known floor of 5,000 ft
    // under an unknown ceiling (`i32::MIN + 2`, numerically below the floor) is an unknown altitude
    // because the ceiling is unknown, and so is an unknown floor over a known ceiling; two known
    // bounds with the floor above the ceiling are refused as before. A volume the path is not near
    // is clear whatever its bounds (a path 5 degrees west), and one it crosses is an unknown
    // altitude. The same for a track with no altitude (`i32::MIN` at a knot).
    //
    // Kills mutation: the comparison done before the sentinels (the refusal would be the same, but
    // `bound_ft` would give the wrong answer for a floor and an unknown ceiling that compare the
    // other way), the unknown bound refused before the lateral test (a far path would be refused),
    // the lateral test taken away from a path with no altitude.
    // REQ: OA-REG-073
    #[test]
    fn an_unknown_bound_or_altitude_is_refused_only_for_a_path_near_the_volume() {
        use crate::core::model::{ALT_NONE, ALT_UNKNOWN};
        let bound = |floor, ceiling| bound_ft((floor, floor), (ceiling, ceiling));
        assert_eq!(bound(5_000, ALT_UNKNOWN), None);
        assert_eq!(bound(ALT_UNKNOWN, 5_000), None);
        assert_eq!(bound(ALT_UNKNOWN, ALT_UNKNOWN), None);
        assert_eq!(bound(ALT_NONE, 5_000), None);
        assert_eq!(bound(5_000, ALT_NONE), None);
        assert_eq!(bound(6_000, 5_000), None);
        assert_eq!(bound(5_000, 5_000), Some(((5_000, 5_000), (5_000, 5_000))));
        assert_eq!(
            bound(-2_000, 100_000),
            Some(((-2_000, -2_000), (100_000, 100_000)))
        );
        // An interval is unknown when either end is, and a floor is above the ceiling only when
        // its low end is above the ceiling's high end.
        assert_eq!(bound_ft((5_000, ALT_UNKNOWN), (9_000, 9_000)), None);
        assert_eq!(bound_ft((5_000, 5_000), (9_000, ALT_UNKNOWN)), None);
        assert_eq!(
            bound_ft((8_000, 12_000), (9_000, 9_500)),
            Some(((8_000, 12_000), (9_000, 9_500)))
        );
        assert_eq!(bound_ft((9_501, 12_000), (9_000, 9_500)), None);
        let area = box_area();
        let at = |path: &SuaTrajectoryKnots, floor, ceiling| {
            probe_sua(path, &area, true, 0, SUA_HORIZON_MS, floor, ceiling)
        };
        let near = crossing_path(|_| 7_000);
        let far = far_path(|_| 7_000);
        for (floor, ceiling) in [
            (5_000, ALT_UNKNOWN),
            (ALT_UNKNOWN, 10_000),
            (ALT_UNKNOWN, ALT_UNKNOWN),
            (ALT_NONE, 10_000),
            (10_000, 5_000),
        ] {
            assert_eq!(
                at(&near, floor, ceiling).refusal,
                SuaRefusal::UnknownAltitude,
                "{floor} {ceiling}"
            );
            let clear = at(&far, floor, ceiling);
            assert_eq!(
                (clear.status, clear.refusal),
                (SuaStatus::Clear, SuaRefusal::None),
                "{floor} {ceiling}"
            );
        }
        // A track with no altitude at one knot.
        let no_altitude = |path: fn(fn(usize) -> i32) -> SuaTrajectoryKnots| {
            let mut out = path(|_| 7_000);
            out.altitude_msl_ft[20] = i32::MIN;
            out
        };
        let crossing = at(&no_altitude(crossing_path), 5_000, 10_000);
        assert_eq!(crossing.refusal, SuaRefusal::UnknownAltitude);
        let away = at(&no_altitude(far_path), 5_000, 10_000);
        assert_eq!(
            (away.status, away.refusal),
            (SuaStatus::Clear, SuaRefusal::None)
        );
    }

    // Derivation: a limit above the ground is an interval of MSL feet (the terrain under the volume
    // added to it, lowest to highest). A path of constant altitude through the volume is clear below
    // the floor's low end (5,999 under 6,000), ambiguous from there up to the floor's high end less
    // one foot (6,000 to 7,999), an entry from the high end (8,000) to the ceiling's low end (9,000),
    // ambiguous above it up to the ceiling's high end (9,001 to 11,000) and clear above that (11,001).
    // A path far from the volume is clear at every altitude, and the answer for intervals of no width
    // is that of `probe_sua` (the other tests).
    //
    // Kills mutation: `<` for `<=` or `>` for `>=` at any of the four ends (each end is tested one
    // foot either side), the floor's ends or the ceiling's swapped, an ambiguous sample taken for an
    // entry or for clear, the lateral test left out of the ambiguous result.
    // REQ: OA-REG-073
    #[test]
    fn an_interval_limit_is_clear_below_its_low_end_an_entry_from_its_high_end_and_ambiguous_between(
    ) {
        let area = box_area();
        let at = |path: &SuaTrajectoryKnots| {
            probe_sua_bands(
                path,
                &area,
                (true, 0, SUA_HORIZON_MS),
                (6_000, 8_000),
                (9_000, 11_000),
            )
        };
        let outcome = |altitude: i32| {
            let result = at(&crossing_path(|_| altitude));
            (result.status, result.refusal)
        };
        let clear = (SuaStatus::Clear, SuaRefusal::None);
        let entry = (SuaStatus::Entry, SuaRefusal::None);
        let ambiguous = (SuaStatus::Unavailable, SuaRefusal::AglBandAmbiguous);
        assert_eq!(outcome(5_999), clear);
        assert_eq!(outcome(6_000), ambiguous);
        assert_eq!(outcome(7_999), ambiguous);
        assert_eq!(outcome(8_000), entry);
        assert_eq!(outcome(9_000), entry);
        assert_eq!(outcome(9_001), ambiguous);
        assert_eq!(outcome(11_000), ambiguous);
        assert_eq!(outcome(11_001), clear);
        for altitude in [5_999, 7_000, 8_500, 10_000, 11_001] {
            let result = at(&far_path(|_| altitude));
            assert_eq!((result.status, result.refusal), clear, "{altitude}");
        }
        // A path that climbs from below the band to above it enters where it is surely in it.
        let climbing = crossing_path(|i| 5_000 + 200 * i as i32);
        assert_eq!(at(&climbing).status, SuaStatus::Entry);
    }

    // Derivation: a narrow volume (0.002 degree wide, 0.004 degree east of the last position A of
    // a path that stands still there for 39 knots and then goes to B, 0.004 degree east of the
    // volume) lies between the last two samples, which are 0.01 degree (about 840 m) apart, so the
    // geometry cannot certify the step (A is 336 m from the volume, under the step), and only
    // the altitude can; the steps before it have no length and are certified. A step is certified by
    // its altitude when both ends are below the floor or both above the ceiling, and not when an end
    // is at the floor or the ceiling, or when one end is on each side. From A to B at (5,000,
    // 4,999), (4,999, 5,000) or (4,999, 5,001) ft, floor 5,000, and at (10,000, 10,001),
    // (10,001, 10,000) or (10,001, 9,999) ft, ceiling 10,000, the step is `UnsampledPossibleEntry`;
    // at 4,999 and 4,999, or 10,001 and 10,001, it is clear (every sample tested). A window that ends at the
    // knot where the path first is inside the volume (knot 11, 330 s, 0.1 degree inside the edge) has
    // no entry: the sample at the end of the window is not in the window, and the step to it is not
    // certified.
    //
    // Kills mutation: `<=` or `>=` for the strict comparison of an end of the step with the floor or
    // the ceiling, `||` for `&&` between the two ends, `<=` for `<` on the end of the window.
    // REQ: OA-REG-073
    #[test]
    fn a_step_is_certified_by_altitude_only_with_both_ends_outside_the_band_and_a_window_ends_before_its_last_sample(
    ) {
        let ring: &[(i32, i32)] = &[
            (409_000_000, -869_960_000),
            (409_000_000, -869_940_000),
            (411_000_000, -869_940_000),
            (411_000_000, -869_960_000),
        ];
        let narrow = build_area_e7(&[ring], 0.0).unwrap();
        let run = |prior: i32, altitude: i32| {
            let mut path = knots_by(|i| {
                (
                    410_000_000,
                    if i < 40 { -870_000_000 } else { -869_900_000 },
                )
            });
            for i in 0..41 {
                path.altitude_msl_ft[i] = if i < 40 { prior } else { altitude };
            }
            let result = probe_sua_with(
                false,
                &path,
                &narrow,
                (true, 0, SUA_HORIZON_MS),
                ((5_000, 5_000), (10_000, 10_000)),
                &mut 0,
            );
            (result.status, result.refusal)
        };
        let uncertain = (SuaStatus::Unavailable, SuaRefusal::UnsampledPossibleEntry);
        let clear = (SuaStatus::Clear, SuaRefusal::None);
        for (prior, altitude) in [
            (5_000, 4_999),
            (4_999, 5_000),
            (4_999, 5_001),
            (10_000, 10_001),
            (10_001, 10_000),
            (10_001, 9_999),
        ] {
            assert_eq!(run(prior, altitude), uncertain, "{prior} {altitude}");
        }
        assert_eq!(run(4_999, 4_999), clear);
        assert_eq!(run(10_001, 10_001), clear);
        // The window ends at the first sample inside the box.
        let area = box_area();
        let ended = probe_sua_bands(
            &crossing_path(|_| 7_000),
            &area,
            (true, 0, 330_000),
            (5_000, 5_000),
            (10_000, 10_000),
        );
        assert_eq!((ended.status, ended.refusal), uncertain);
        let open = probe_sua_bands(
            &crossing_path(|_| 7_000),
            &area,
            (true, 0, 330_001),
            (5_000, 5_000),
            (10_000, 10_000),
        );
        assert_eq!(open.status, SuaStatus::Entry);
        assert_eq!(open.entry_ms, 330_000);
    }

    /// A stationary path (41 knots at one position) over `lat_e7`, `lon_e7`.
    fn still_at(lat_e7: i32, lon_e7: i32) -> SuaTrajectoryKnots {
        knots_by(|_| (lat_e7, lon_e7))
    }

    /// The samples tested with the skip and without it, and whether the results are the same.
    fn tested_with_and_without(path: &SuaTrajectoryKnots, area: &Area) -> (usize, usize) {
        let run = |skip, tested: &mut usize| {
            probe_sua_with(
                skip,
                path,
                area,
                (true, 0, SUA_HORIZON_MS),
                ((5_000, 5_000), (10_000, 10_000)),
                tested,
            )
        };
        let (mut with, mut every) = (0, 0);
        assert_eq!(run(true, &mut with), run(false, &mut every));
        (with, every)
    }

    // Derivation: for a stationary path the margin is `SUA_BOX_MARGIN_DEG` and nothing of the
    // length. A path whose latitude is exactly the area's box edge less (or plus) the margin, in
    // f64, is not left out (the comparison is strict: the geometry tests it, and finds it clear),
    // and one E7 unit farther is. The search finds an edge whose latitude has such a latitude
    // on the E7 grid (rounding does not give one for every ring). The same for the poleward limit:
    // a path whose latitude plus the margin is exactly 70 degrees is not left out, because the
    // margin is applied at 70 degrees at most, and one E7 unit more is not either (the geometry
    // decides); and the cosine takes the latitude plus the margin: for a path at 40 N the margin of
    // longitude is 0.05 / cos(40.05 degrees), more than 0.05 / cos(39.95 degrees), and a path
    // between the two (the middle of them, on the E7 grid) is not left out.
    //
    // Kills mutation: the comparisons of the box edges made `<=`/`>=` (latitude), the poleward
    // limit made `>=` or its sum a difference, the sum in the cosine a difference.
    // REQ: OA-REG-073
    #[test]
    fn a_path_exactly_at_the_margin_is_tested_and_one_unit_beyond_is_not() {
        let ring_at = |lat: i32| -> Vec<(i32, i32)> {
            vec![
                (lat - 1_000_000, -871_000_000),
                (lat - 1_000_000, -869_000_000),
                (lat + 1_000_000, -869_000_000),
                (lat + 1_000_000, -871_000_000),
            ]
        };
        let degrees = |v: i32| f64::from(v) * DEG_PER_E7;
        // A ring whose south edge is `south` and north edge `north`.
        let ring_between = |south: i32, north: i32| -> Vec<(i32, i32)> {
            vec![
                (south, -871_000_000),
                (south, -869_000_000),
                (north, -869_000_000),
                (north, -871_000_000),
            ]
        };
        // The latitude on the E7 grid that is exactly `target`, if there is one.
        let on_grid = |target: f64| -> Option<i32> {
            let near = (target / DEG_PER_E7).round() as i32;
            (near - 3..=near + 3).find(|&v| degrees(v) == target)
        };
        // An area, and a path latitude that is exactly the area's box edge less (south) or plus
        // (north) the margin, for the first edge from a few base latitudes that has one: a sum in
        // f64 lands on the E7 grid for some edges and not for others.
        let tie = |north: bool| -> Option<(Area, i32)> {
            for base in [410, 300, 250, 350, 450, 500, 550, 200] {
                for edge in (base * 1_000_000)..(base * 1_000_000 + 2_000) {
                    // A geodesic edge bulges poleward of its ends, so the north edge is an apex:
                    // the farthest point north of the ring is then its own vertex.
                    let ring = if north {
                        vec![
                            (edge - 2_000_000, -871_000_000),
                            (edge - 2_000_000, -869_000_000),
                            (edge, -870_000_000),
                        ]
                    } else {
                        ring_between(edge, edge + 2_000_000)
                    };
                    let area = build_area_e7(&[ring.as_slice()], 0.0).unwrap();
                    let bbox = area.bbox.unwrap();
                    let target = if north {
                        bbox.max_lat + SUA_BOX_MARGIN_DEG
                    } else {
                        bbox.min_lat - SUA_BOX_MARGIN_DEG
                    };
                    if let Some(v) = on_grid(target) {
                        return Some((area, v));
                    }
                }
            }
            None
        };
        let (area, south_path) = tie(false).unwrap();
        let (with, every) = tested_with_and_without(&still_at(south_path, -870_000_000), &area);
        assert_eq!(with, every, "south tie");
        assert!(every > 0);
        let (with, _) = tested_with_and_without(&still_at(south_path - 1, -870_000_000), &area);
        assert_eq!(with, 0, "one unit south of the tie");
        let (area, north_path) = tie(true).unwrap();
        let (with, every) = tested_with_and_without(&still_at(north_path, -870_000_000), &area);
        assert_eq!(with, every, "north tie");
        assert!(every > 0);
        let (with, _) = tested_with_and_without(&still_at(north_path + 1, -870_000_000), &area);
        assert_eq!(with, 0, "one unit north of the tie");
        // The poleward limit: a path far from a 41 N area whose latitude plus the margin is 70
        // degrees exactly.
        let area = build_area_e7(&[ring_at(410_000_000).as_slice()], 0.0).unwrap();
        let pole = (699_000_000..=700_000_000)
            .find(|&v| degrees(v) + SUA_BOX_MARGIN_DEG == 70.0)
            .unwrap();
        let (with, every) = tested_with_and_without(&still_at(pole, -870_000_000), &area);
        assert_eq!(with, 0, "at the limit the path is left out");
        assert!(every > 0);
        let (with, every) = tested_with_and_without(&still_at(pole + 1, -870_000_000), &area);
        assert_eq!(with, every, "one unit past the limit the geometry decides");
        // The cosine: the margin of longitude at the poleward latitude of the path and the area,
        // widened by the margin, is more than the one with the margin taken off.
        let bbox = area.bbox.unwrap();
        let reach = bbox.max_lat;
        let wide = SUA_BOX_MARGIN_DEG / oa_math::cos((reach + SUA_BOX_MARGIN_DEG).to_radians());
        let narrow = SUA_BOX_MARGIN_DEG / oa_math::cos((reach - SUA_BOX_MARGIN_DEG).to_radians());
        assert!(wide > narrow);
        let middle = bbox.max_lon + (wide + narrow) / 2.0;
        let lon = (middle / DEG_PER_E7).round() as i32;
        assert!(degrees(lon) < bbox.max_lon + wide && degrees(lon) > bbox.max_lon + narrow);
        let (with, every) = tested_with_and_without(&still_at(410_000_000, lon), &area);
        assert_eq!(with, every, "between the two margins the path is tested");
        assert!(every > 0);
        let (with, _) = tested_with_and_without(&still_at(410_000_000, lon + 4_000), &area);
        assert_eq!(
            with, 0,
            "0.0004 degrees beyond the wider margin it is left out"
        );
    }

    // Derivation: a longitude of exactly 179 degrees (1,790,000,000) is not past the guard of the
    // antimeridian, so a path there is left out when far from a volume at 87 W, and one E7 unit
    // more is not.
    //
    // Kills mutation: the guard `>=`.
    // REQ: OA-REG-073
    #[test]
    fn a_longitude_exactly_at_the_guard_is_left_out_and_one_unit_past_is_not() {
        let area = box_area();
        let (with, every) = tested_with_and_without(&still_at(410_000_000, 1_790_000_000), &area);
        assert_eq!(with, 0);
        assert!(every > 0);
        let (with, every) = tested_with_and_without(&still_at(410_000_000, -1_790_000_000), &area);
        assert_eq!(with, 0);
        assert!(every > 0);
        let (with, every) = tested_with_and_without(&still_at(410_000_000, 1_790_000_001), &area);
        assert_eq!(with, every);
        let (with, every) = tested_with_and_without(&still_at(410_000_000, -1_790_000_001), &area);
        assert_eq!(with, every);
    }

    // The sample loop of the probe as it was when every sample's exact distance to the nearest edge
    // was found at the sample (`area_edge_distance_e7`), kept verbatim as the reference of the test
    // below. It starts where the checks of the schedule, the window, the altitudes and the times
    // have passed and no prefilter has left the path out.
    use crate::core::geom::area_edge_distance_e7;

    fn reference_loop(
        trajectory: &SuaTrajectoryKnots,
        area: &Area,
        (active_start_ms, active_end_ms): (i64, i64),
        (floor, ceiling): ((i32, i32), (i32, i32)),
        tested: &mut usize,
    ) -> SuaProbeResult {
        let count = usize::from(trajectory.sample_count);
        let mut all_active_segments_certified = true;
        // A sample of the path in the part of a band that is not certain: the answer can then rest on
        // the band. A sample inside the area at such an altitude leaves the steps to and from it
        // uncertified (the geometry does not put it outside and the altitude is not outside), so the
        // last test below is `AglBandAmbiguous` for it as well, after the entry a later sample may give.
        let mut ambiguous_altitude = false;
        let mut previous: Option<(i64, i32, i32, i32, bool, f64)> = None;
        for index in 0..(count - 1) {
            let (
                Some(&t0),
                Some(&t1),
                Some(&lat0),
                Some(&lon0),
                Some(&lat1),
                Some(&lon1),
                Some(&alt0),
                Some(&alt1),
            ) = (
                trajectory.time_ms.get(index),
                trajectory.time_ms.get(index + 1),
                trajectory.lat_e7.get(index),
                trajectory.lon_e7.get(index),
                trajectory.lat_e7.get(index + 1),
                trajectory.lon_e7.get(index + 1),
                trajectory.altitude_msl_ft.get(index),
                trajectory.altitude_msl_ft.get(index + 1),
            )
            else {
                return unavailable(SuaRefusal::InvalidPosition);
            };
            let start = t0.max(active_start_ms);
            let end = t1.min(active_end_ms);
            if start >= end {
                continue;
            }
            let segment_duration = t1 - t0;
            let active_duration = end - start;
            let subdivisions = ((active_duration + SUA_SUBSTEP_MS - 1) / SUA_SUBSTEP_MS).max(1);
            for sample_index in 0..=subdivisions {
                let elapsed = active_duration * sample_index / subdivisions;
                let time = start + elapsed;
                let fraction = (time - t0) as f64 / segment_duration as f64;
                let (lat, lon) = match interpolate_e7(lat0, lon0, lat1, lon1, fraction) {
                    Ok(value) => value,
                    Err(_) => return unavailable(SuaRefusal::InvalidPosition),
                };
                let altitude_value = oa_ieee::round(
                    f64::from(alt0) + (f64::from(alt1) - f64::from(alt0)) * fraction,
                );
                if !altitude_value.is_finite()
                    || altitude_value < f64::from(i32::MIN)
                    || altitude_value > f64::from(i32::MAX)
                {
                    return unavailable(SuaRefusal::UnknownAltitude);
                }
                let altitude = altitude_value as i32;
                if previous.is_some_and(|(prior_time, ..)| prior_time == time) {
                    continue;
                }
                *tested = tested.saturating_add(1);
                let inside = match area_inside_e7(area, lat, lon) {
                    Ok(value) => value,
                    Err(_) => return unavailable(SuaRefusal::InvalidPosition),
                };
                let edge_distance = match area_edge_distance_e7(area, lat, lon) {
                    Ok(value) => value,
                    Err(_) => return unavailable(SuaRefusal::InvalidPosition),
                };
                let outside_band = altitude < floor.0 || altitude > ceiling.1;
                let surely_inside_band = altitude >= floor.1 && altitude <= ceiling.0;
                if !outside_band && !surely_inside_band {
                    ambiguous_altitude = true;
                }
                if time < active_end_ms && surely_inside_band && inside {
                    if edge_distance <= SUA_BOUNDARY_AMBIGUITY_M {
                        return unavailable(SuaRefusal::UnsampledPossibleEntry);
                    }
                    return SuaProbeResult {
                        status: SuaStatus::Entry,
                        refusal: SuaRefusal::None,
                        reserved: [0; 6],
                        entry_ms: time,
                    };
                }
                if let Some((
                    prior_time,
                    prior_lat,
                    prior_lon,
                    prior_alt,
                    prior_inside,
                    prior_edge_distance,
                )) = previous
                {
                    let movement = match distance_e7(prior_lat, prior_lon, lat, lon) {
                        Ok(value) => value,
                        Err(_) => return unavailable(SuaRefusal::InvalidPosition),
                    };
                    let altitude_outside_same_side = (prior_alt < floor.0 && altitude < floor.0)
                        || (prior_alt > ceiling.1 && altitude > ceiling.1);
                    let geometry_outside_for_interval = !prior_inside
                        && !inside
                        && prior_edge_distance > movement
                        && edge_distance > movement;
                    if time <= active_end_ms
                        && prior_time < active_end_ms
                        && !altitude_outside_same_side
                        && !geometry_outside_for_interval
                    {
                        all_active_segments_certified = false;
                    }
                }
                previous = Some((time, lat, lon, altitude, inside, edge_distance));
            }
        }
        if all_active_segments_certified {
            SuaProbeResult {
                status: SuaStatus::Clear,
                refusal: SuaRefusal::None,
                reserved: [0; 6],
                entry_ms: NO_SUA_ENTRY_MS,
            }
        } else if ambiguous_altitude {
            unavailable(SuaRefusal::AglBandAmbiguous)
        } else {
            unavailable(SuaRefusal::UnsampledPossibleEntry)
        }
    }

    /// A ring of `n` vertices of about 0.35 by 0.45 degrees around (41.0, -87.0).
    fn round_area(n: i32) -> Area {
        let ring: Vec<(i32, i32)> = (0..n)
            .map(|i| {
                let a = f64::from(i) * core::f64::consts::TAU / f64::from(n);
                (
                    410_000_000 + (a.sin() * 3_500_000.0) as i32,
                    -870_000_000 + (a.cos() * 4_500_000.0) as i32,
                )
            })
            .collect();
        build_area_e7(&[ring.as_slice()], 0.0).unwrap()
    }

    // Derivation: the distance of a sample to the nearest edge is asked only by the two tests that
    // use it, against the length of the step and against the boundary ambiguity, and is then
    // decided by the estimate where it can be. Paths of every kind near three areas (a box, a ring
    // of 8 and one of 40 edges): across, along the edge, toward it, short of it and away, still,
    // fast and slow, at altitudes inside, on either side of and at the edge of the band, and
    // with the active window whole, cut at either end and inside one step. The result, its
    // refusal and its entry time are those of the probe that solved every sample.
    //
    // Kills mutation: a bound of the distance on the wrong side of the step, the step's end that
    // is not asked, the first end asked after the second, an `||` for an `&&` of the two ends.
    // REQ: OA-REG-073
    #[test]
    fn the_probe_gives_the_result_of_solving_the_distance_of_every_sample() {
        let areas = [box_area(), round_area(8), round_area(40)];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let windows = [
            (0, SUA_HORIZON_MS),
            (SUA_HORIZON_MS / 4, SUA_HORIZON_MS / 2),
            (-1_000, SUA_HORIZON_MS / 3),
            (SUA_HORIZON_MS / 2, SUA_HORIZON_MS + 5_000),
            (45_000, 60_000),
        ];
        let bands = [
            ((5_000, 5_000), (10_000, 10_000)),
            ((4_000, 6_000), (9_000, 11_000)),
            ((0, 0), (i32::MAX, i32::MAX)),
        ];
        let altitudes = [4_999, 5_000, 7_000, 10_000, 10_001, 12_000];
        let (mut entries, mut clears, mut refusals) = (0, 0, 0);
        for area in &areas {
            for _ in 0..200 {
                let (lat0, lon0) = (
                    410_000_000 + next(14_000_000) as i32 - 7_000_000,
                    -870_000_000 + next(14_000_000) as i32 - 7_000_000,
                );
                let (dlat, dlon) = match next(6) {
                    0 => (0, 0),
                    1 => (next(20_000) as i32 - 10_000, next(20_000) as i32 - 10_000),
                    2 => (
                        next(200_000) as i32 - 100_000,
                        next(200_000) as i32 - 100_000,
                    ),
                    3 => (
                        next(600_000) as i32 - 300_000,
                        next(600_000) as i32 - 300_000,
                    ),
                    4 => (0, next(400_000) as i32 - 200_000),
                    _ => (next(400_000) as i32 - 200_000, 0),
                };
                let base = altitudes[next(altitudes.len() as u64) as usize];
                let climb = [0, 5, -5, 400][next(4) as usize];
                let mut path = knots_by(|i| (lat0 + dlat * i as i32, lon0 + dlon * i as i32));
                for i in 0..41 {
                    path.altitude_msl_ft[i] = base + climb * i as i32;
                }
                let (window, band) = (windows[next(5) as usize], bands[next(3) as usize]);
                let given = (true, window.0, window.1);
                let (mut tested, mut reference_tested) = (0, 0);
                let result = probe_sua_with(false, &path, area, given, band, &mut tested);
                let (floor, ceiling) = bound_ft(band.0, band.1).unwrap();
                let reference =
                    reference_loop(&path, area, window, (floor, ceiling), &mut reference_tested);
                assert_eq!(
                    result, reference,
                    "{lat0} {lon0} {dlat} {dlon} {base} {window:?}"
                );
                assert_eq!(tested, reference_tested);
                match result.status {
                    SuaStatus::Entry => entries += 1,
                    SuaStatus::Clear => clears += 1,
                    SuaStatus::Unavailable => refusals += 1,
                }
            }
        }
        // The cases are of every kind, or the test proves nothing about one.
        assert!(
            entries > 20 && clears > 50 && refusals > 10,
            "{entries} {clears} {refusals}"
        );
    }
}
