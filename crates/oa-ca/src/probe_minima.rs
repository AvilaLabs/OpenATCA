//! The vertical minimum the conflict probe judges a pair by (OA-REG-073).
//!
//! It is conflict alert's (OA-CA-008): the volumes of the same configuration, the first that holds
//! a place, and of a pair the largest at each aircraft's own place and at the midpoint. Conflict
//! alert asks it of the places now; the probe asks it of every segment of its prediction, so a
//! place is there a [`Stretch`], the box and altitude range an aircraft is in during the segment,
//! and the answer is the largest minimum of any place in it. It is never below
//! [`PROBE_VERTICAL_FT`], whatever smaller minimum a volume has.
//!
//! A stretch that lies in another has a minimum no larger than the other's: a volume that holds
//! the outer one whole holds the inner one whole, and a volume the inner one meets the outer one
//! meets. The prefilters rest on it.

use oa_safety::geom::{polygon_contains, Polygon};

use crate::probe::{ProbeTrajectory, PROBE_VERTICAL_FT};
use crate::types::{Area, CaConfig, Volume};
use crate::volume::widest_minima;

/// A stretch is widened by this before it is laid on a volume's area, 1e-7 degree (222 m of
/// latitude, 38 m of longitude at 80 degrees): a geodesic between two knots leaves the box of the knots.
const EDGE_E7: i64 = 20_000;
const LAT_LIMIT_E7: i64 = 900_000_000;
const LON_LIMIT_E7: i64 = 1_800_000_000;

/// Where an aircraft is during a part of its prediction: the least and the greatest latitude and
/// longitude, 1e-7 degree, and altitude, feet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stretch {
    pub lat_e7: (i64, i64),
    pub lon_e7: (i64, i64),
    pub alt_ft: (i64, i64),
}

/// The vertical minima of a conflict-alert configuration, as the probe reads them.
#[derive(Clone, Copy, Debug)]
pub struct ProbeMinima<'a> {
    /// `None` when no volume has more than [`PROBE_VERTICAL_FT`], so there is nothing to look up.
    config: Option<&'a CaConfig>,
    widest_ft: f64,
}

impl<'a> ProbeMinima<'a> {
    /// [`PROBE_VERTICAL_FT`] at every place.
    pub const UNIFORM: ProbeMinima<'static> = ProbeMinima {
        config: None,
        widest_ft: PROBE_VERTICAL_FT,
    };

    pub fn of(config: &'a CaConfig) -> Self {
        let (_, widest_ft) = widest_minima(config, false);
        if widest_ft > PROBE_VERTICAL_FT {
            Self {
                config: Some(config),
                widest_ft,
            }
        } else {
            Self::UNIFORM
        }
    }

    /// The largest minimum any pair can be given, feet.
    pub fn widest_ft(&self) -> f64 {
        self.widest_ft
    }

    /// The largest minimum at any place of `stretch`, feet. Work: one pass over the volumes.
    pub fn over(&self, stretch: &Stretch) -> f64 {
        let Some(config) = self.config else {
            return PROBE_VERTICAL_FT;
        };
        let mut largest = PROBE_VERTICAL_FT;
        for volume in config.volumes.iter().take(config.n_volumes) {
            match share(volume, stretch) {
                Share::None => {}
                Share::Part => largest = oa_math::max_f64(largest, volume.v_ft),
                // No place of the stretch gets as far as the volumes after this one.
                Share::Whole => return oa_math::max_f64(largest, volume.v_ft),
            }
        }
        oa_math::max_f64(largest, config.default_volume.v_ft)
    }

    /// The vertical minimum of segment `index` of a pair, feet: the largest over the stretch of
    /// each aircraft and of their midpoint. A place further below either aircraft's lowest altitude
    /// than the widest minimum is not one the pair can be in loss at, and is left out: no volume
    /// that far under the higher aircraft has a part in it.
    pub(crate) fn of_segment(&self, a: &ProbeTrajectory, b: &ProbeTrajectory, index: usize) -> f64 {
        if self.config.is_none() {
            return PROBE_VERTICAL_FT;
        }
        let (Some(a0), Some(a1), Some(b0), Some(b1)) = (
            knot(a, index),
            knot(a, index + 1),
            knot(b, index),
            knot(b, index + 1),
        ) else {
            return self.widest_ft;
        };
        let (m0, m1) = (between(a0, b0), between(a1, b1));
        let lowest_ft =
            a0[2].min(a1[2]).max(b0[2].min(b1[2])) - oa_ieee::ceil(self.widest_ft) as i64;
        [
            stretch_of(&[a0, a1]),
            stretch_of(&[b0, b1]),
            stretch_of(&[m0.0, m0.1, m1.0, m1.1]),
        ]
        .iter()
        .filter(|stretch| stretch.alt_ft.1 >= lowest_ft)
        .map(|stretch| {
            self.over(&Stretch {
                alt_ft: (stretch.alt_ft.0.max(lowest_ft), stretch.alt_ft.1),
                ..*stretch
            })
        })
        .fold(PROBE_VERTICAL_FT, oa_math::max_f64)
    }
}

/// Latitude, longitude (1e-7 degree) and altitude (feet).
type Knot = [i64; 3];

fn knot(t: &ProbeTrajectory, index: usize) -> Option<Knot> {
    Some([
        i64::from(*t.lat_e7.get(index)?),
        i64::from(*t.lon_e7.get(index)?),
        i64::from(*t.altitude_ft.get(index)?),
    ])
}

/// The midpoint of two knots, rounded down and rounded up. Of two on either side of the
/// antimeridian it is given both ends of the longitude range, which [`stretch_of`] reads as all.
fn between([alat, alon, aalt]: Knot, [blat, blon, balt]: Knot) -> (Knot, Knot) {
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
fn stretch_of(knots: &[Knot]) -> Stretch {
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

fn share(volume: &Volume, stretch: &Stretch) -> Share {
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
            (low - EDGE_E7).clamp(-limit, limit),
            (high + EDGE_E7).clamp(-limit, limit),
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
