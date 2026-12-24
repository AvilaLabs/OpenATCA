//! The largest minima of any place an aircraft can be in during a part of its prediction (OA-CA-008).
//! Conflict alert and the conflict probe both ask it of the volumes. Core (pure).
//!
//! A stretch that lies in another has minima no larger than the other's: a volume that holds the
//! outer one whole holds the inner one whole, and a volume the inner one meets the outer one meets.

use oa_safety::geom::{polygon_contains, Polygon};

use crate::types::{Area, CaConfig, Volume};
use crate::volume::{volumes_among, VolumeSet};

pub(crate) const LAT_LIMIT_E7: i64 = 900_000_000;
pub(crate) const LON_LIMIT_E7: i64 = 1_800_000_000;

/// Where an aircraft is during a part of its prediction: the least and the greatest latitude and
/// longitude, 1e-7 degree, and altitude, feet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stretch {
    pub lat_e7: (i64, i64),
    pub lon_e7: (i64, i64),
    pub alt_ft: (i64, i64),
}

/// Latitude, longitude (1e-7 degree) and altitude (feet).
pub(crate) type Knot = [i64; 3];

/// The midpoint of two knots, rounded down and rounded up. Of two on either side of the
/// antimeridian it is given both ends of the longitude range, which [`stretch_of`] reads as all.
pub(crate) fn between([alat, alon, aalt]: Knot, [blat, blon, balt]: Knot) -> (Knot, Knot) {
    let down = |x: i64, y: i64| i64::div_euclid(x + y, 2);
    let up = |x: i64, y: i64| i64::div_euclid(x + y + 1, 2);
    let (west, east) = if (alon - blon).abs() > LON_LIMIT_E7 {
        (-LON_LIMIT_E7, LON_LIMIT_E7)
    } else {
        (down(alon, blon), up(alon, blon))
    };
    (
        [down(alat, blat), west, down(aalt, balt)],
        [up(alat, blat), east, up(aalt, balt)],
    )
}

/// The extent of the knots. Two of them more than 180 degrees of longitude apart are on either
/// side of the antimeridian, and the extent then has every longitude.
pub(crate) fn stretch_of(knots: &[Knot]) -> Stretch {
    let span = |axis: fn(&Knot) -> i64| {
        knots
            .iter()
            .map(axis)
            .fold((i64::MAX, i64::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            })
    };
    let lon = span(|knot| knot[1]);
    Stretch {
        lat_e7: span(|knot| knot[0]),
        lon_e7: if lon.1 - lon.0 > LON_LIMIT_E7 {
            (-LON_LIMIT_E7, LON_LIMIT_E7)
        } else {
            lon
        },
        alt_ft: span(|knot| knot[2]),
    }
}

/// The largest horizontal (metres) and the largest vertical minimum (feet), each by itself, of any
/// place in `stretch` widened on every side by `edge_e7`, 1e-7 degree, looking only at the volumes `among`,
/// and those of them a place of it can be in. Work: one pass over the volumes.
pub(crate) fn largest_minima(
    cfg: &CaConfig,
    among: VolumeSet,
    stretch: &Stretch,
    edge_e7: i64,
) -> ((f64, f64), VolumeSet) {
    let mut largest = (0.0, 0.0);
    let mut met = 0;
    let mut take = |volume: &Volume| {
        largest = (
            oa_math::max_f64(largest.0, volume.h_m),
            oa_math::max_f64(largest.1, volume.v_ft),
        );
        largest
    };
    for (volume, own) in volumes_among(cfg, among) {
        let share = share(volume, stretch, edge_e7);
        if share != Share::None {
            met |= own;
            take(volume);
        }
        // No place of the stretch gets as far as the volumes after this one.
        if share == Share::Whole {
            return (largest, met);
        }
    }
    (take(&cfg.default_volume), met)
}

/// How much of a stretch a volume holds. `Part` is also the answer when it is not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Share {
    None,
    Part,
    Whole,
}

/// The share of the span `inner` that the closed span `low..=high` holds.
fn share_of_span(inner: (i64, i64), low: i64, high: i64) -> Share {
    if inner.1 < low || inner.0 > high {
        Share::None
    } else if inner.0 >= low && inner.1 <= high {
        Share::Whole
    } else {
        Share::Part
    }
}

fn both(one: Share, other: Share) -> Share {
    match (one, other) {
        (Share::None, _) | (_, Share::None) => Share::None,
        (Share::Whole, Share::Whole) => Share::Whole,
        _ => Share::Part,
    }
}

fn share(volume: &Volume, stretch: &Stretch, edge_e7: i64) -> Share {
    let band = share_of_span(
        stretch.alt_ft,
        i64::from(volume.alt_lo_ft),
        i64::from(volume.alt_hi_ft),
    );
    if band == Share::None {
        return band;
    }
    let widened = |(low, high): (i64, i64), limit: i64| {
        (
            (low - edge_e7).clamp(-limit, limit),
            (high + edge_e7).clamp(-limit, limit),
        )
    };
    let (lat, lon) = (
        widened(stretch.lat_e7, LAT_LIMIT_E7),
        widened(stretch.lon_e7, LON_LIMIT_E7),
    );
    let area = match &volume.area {
        Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        } => both(
            share_of_span(lat, i64::from(*lat_min_e7), i64::from(*lat_max_e7)),
            share_of_span(lon, i64::from(*lon_min_e7), i64::from(*lon_max_e7)),
        ),
        Area::Polygon(polygon) => share_of_box(polygon, lat, lon),
    };
    both(band, area)
}

/// The share of the box `lat`, `lon` that `polygon` holds: a part when an edge meets the box, else
/// all of it or none, as for any one of its corners.
fn share_of_box(polygon: &Polygon, lat: (i64, i64), lon: (i64, i64)) -> Share {
    let n = usize::from(polygon.n);
    let vertices = polygon.lat_e7.iter().zip(&polygon.lon_e7).take(n);
    let next = vertices.clone().cycle().skip(1);
    let meets = vertices.zip(next).any(|((&alat, &alon), (&blat, &blon))| {
        edge_meets_box(
            (i64::from(alat), i64::from(alon)),
            (i64::from(blat), i64::from(blon)),
            lat,
            lon,
        )
    });
    let (Ok(corner_lat), Ok(corner_lon)) = (i32::try_from(lat.0), i32::try_from(lon.0)) else {
        return Share::Part;
    };
    if meets {
        Share::Part
    } else if polygon_contains(polygon, corner_lat, corner_lon) {
        Share::Whole
    } else {
        Share::None
    }
}

/// Whether the straight edge from `a` to `b` (latitude, longitude) has a point in the closed box:
/// their extents meet on both axes and the corners are not all on one side of the edge's line.
fn edge_meets_box(a: (i64, i64), b: (i64, i64), lat: (i64, i64), lon: (i64, i64)) -> bool {
    if a.0.max(b.0) < lat.0 || a.0.min(b.0) > lat.1 || a.1.max(b.1) < lon.0 || a.1.min(b.1) > lon.1
    {
        return false;
    }
    let side = |corner: (i64, i64)| {
        i128::from(b.0 - a.0) * i128::from(corner.1 - a.1)
            - i128::from(b.1 - a.1) * i128::from(corner.0 - a.0)
    };
    let sides = [
        (lat.0, lon.0),
        (lat.0, lon.1),
        (lat.1, lon.0),
        (lat.1, lon.1),
    ]
    .map(side);
    !(sides.iter().all(|s| *s > 0) || sides.iter().all(|s| *s < 0))
}
