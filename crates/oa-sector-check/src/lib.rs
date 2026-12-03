#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-sector-check: an exact check that a set of sector volumes tiles a centre's airspace with
//! no gap and no overlap (tracker row w5-15, first slice). Class: core (RULESET B1, B7).
//!
//! Coordinates are integer degrees times 10^7 (`i32` latitude and longitude); altitudes are
//! integer feet, floor inclusive and ceiling exclusive. An edge is the straight segment between
//! its two vertices in the latitude/longitude plane. This is a planar check of the stored
//! vertices, not of great-circle edges: an arc must already be vertices. A volume across the
//! antimeridian is refused ([`Refusal::Antimeridian`]).
//!
//! # What is checked
//!
//! 1. Each ring (the boundary's and each volume's): at least 3 vertices, no repeated consecutive
//!    vertex, nonzero area, no self-intersection or self-touching, floor below ceiling.
//! 2. If every ring is sound, each altitude layer: the intervals between the sorted distinct
//!    floors and ceilings of every volume and the boundary. In a layer the volumes tile the
//!    boundary exactly when the directed edges of the active volumes (counter-clockwise) and the
//!    reversed edges of the boundary (if active), each split at every vertex lying on it, cancel
//!    in pairs. Cancellation is the whole test. Proof: let `w_k` be the indicator of volume `k`
//!    and `w_B` that of the boundary, and `f = sum(w_k) - w_B`. The boundary chain of `f` is the
//!    sum of the volume edges less the boundary edges, so if all split edges cancel in pairs that
//!    chain is zero and `f` is constant on the plane; `f` is zero far away, so `f` is zero
//!    everywhere. Then every point of the boundary is in exactly one volume, and no point
//!    outside it is in any. A gap and an overlap of equal area cannot hide each other: each is
//!    bordered by edges nothing cancels. Conversely a true tiling does cancel, because two edges
//!    of a tiling meet only at vertices, and splitting at vertices makes overlapping collinear
//!    edges identical. Proper crossings, repeated edges and the unmatched edges are reported as
//!    the diagnosis of a failed cancellation.
//! 3. A vertex within a caller-given distance of another volume's edge or vertex without lying
//!    on it is a [`Finding::NearMiss`], which does not fail the check.
//!
//! # Order of findings
//!
//! Findings sort by the derived order of [`Finding`]: by variant in the order declared, then by
//! field in the order declared. A [`Point`] sorts by latitude, then longitude; an [`Owner`] sorts
//! the boundary first, then by sector id, then by volume index. The list the caller supplies
//! holds the first findings in that order; the rest are counted in [`Report::overflow`]. Sectors
//! are taken in order of id, so the order of the sectors in the input changes nothing. The order
//! of volumes within a sector, and of the sectors that share an id, is that of the input.
//!
//! Nothing here allocates beyond the limits below, panics, reads a file or uses a float.

extern crate alloc;

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

mod geom;
mod near;
mod ring;
mod sink;
mod tile;

use alloc::vec::Vec;

use geom::ix;
use sink::Sink;

/// The most sectors in one call.
pub const MAX_SECTORS: usize = 128;
/// The most volumes of sectors in one call (the boundary is not counted).
pub const MAX_VOLUMES: usize = 512;
/// The most vertices in one ring.
pub const MAX_RING_VERTICES: usize = 512;
/// The most vertices in all rings, the boundary's included. With the other limits this bounds a
/// layer to about 8192 edges, 33.5 million edge pairs and 67 million edge-vertex tests, and a
/// ring is summed alone, so the `i128` bound in `geom` does not grow with this total.
pub const MAX_VERTICES: usize = 8192;
/// The most distinct altitudes among all floors and ceilings, so at most one fewer layers.
pub const MAX_ALTITUDES: usize = 32;
/// The most pieces (edges after splitting) in one layer. A layer past it is refused.
pub const MAX_PIECES: usize = 65_536;
/// The longest list of findings the caller may supply.
pub const MAX_LIST: usize = 1024;
/// The largest near-miss distance, in 10^-7 degree units (one degree).
pub const MAX_NEAR_MISS: u32 = 10_000_000;
/// The largest latitude, in 10^-7 degrees.
pub const MAX_LAT: i32 = 900_000_000;
/// The largest longitude, in 10^-7 degrees; also the longest span of an edge in longitude.
pub const MAX_LON: i32 = 1_800_000_000;

/// A position, integer degrees times 10^7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct Point {
    pub lat: i32,
    pub lon: i32,
}

/// A ring with a floor and a ceiling. The ring is not closed in storage: the last vertex joins
/// the first. Either orientation is accepted.
#[derive(Debug, Clone, Copy)]
// A7.2: cold struct, size guard waived
pub struct Volume<'a> {
    pub ring: &'a [Point],
    /// Feet, inclusive.
    pub floor_ft: i32,
    /// Feet, exclusive.
    pub ceiling_ft: i32,
}

/// A sector: an id and its volumes. A sector with no volume adds no geometry.
#[derive(Debug, Clone, Copy)]
// A7.2: cold struct, size guard waived
pub struct Sector<'a> {
    pub id: u32,
    pub volumes: &'a [Volume<'a>],
}

/// The boundary and the sectors that are to tile it.
#[derive(Debug, Clone, Copy)]
// A7.2: cold struct, size guard waived
pub struct Input<'a> {
    pub boundary: Volume<'a>,
    pub sectors: &'a [Sector<'a>],
}

/// Which ring a finding is about. The boundary sorts before every volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    Boundary,
    /// The sector's id and the volume's index in the sector's list.
    Volume {
        sector: u32,
        volume: u32,
    },
}

/// An altitude layer, `floor_ft` inclusive to `ceiling_ft` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct Layer {
    pub floor_ft: i32,
    pub ceiling_ft: i32,
}

/// Edge `edge` of a ring as stored: from vertex `edge` to vertex `edge + 1`, the last edge to
/// vertex 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct EdgeRef {
    pub owner: Owner,
    pub edge: u32,
}

/// One finding. `UnmatchedEdge` and `RepeatedEdge` give `from` and `to` as the edge is used by
/// the check: a volume's edge runs counter-clockwise, and the boundary's runs clockwise, so
/// the owner tells which is which. Findings sort in the order the variants are declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finding {
    /// The ring has fewer than 3 vertices.
    TooFewVertices { owner: Owner },
    /// Vertex `vertex` equals the next vertex (the first, for the last).
    RepeatedVertex { owner: Owner, vertex: u32 },
    /// The ring's area is zero.
    ZeroArea { owner: Owner },
    /// Edge `vertex` and edge `other_vertex` share more than their common vertex, or touch.
    SelfIntersection {
        owner: Owner,
        vertex: u32,
        other_vertex: u32,
    },
    /// The floor is not below the ceiling.
    FloorNotBelowCeiling { owner: Owner },
    /// Two sectors have the same id.
    DuplicateSectorId { sector: u32 },
    /// Two edges of different rings cross at a point inside both.
    Crossing {
        layer: Layer,
        first: EdgeRef,
        second: EdgeRef,
    },
    /// Two split edges are the same segment in the same direction: the owners overlap there.
    RepeatedEdge {
        layer: Layer,
        from: Point,
        to: Point,
        first: Owner,
        second: Owner,
    },
    /// A split edge nothing cancels: a gap or an overlap borders it.
    UnmatchedEdge {
        layer: Layer,
        from: Point,
        to: Point,
        owner: Owner,
    },
    /// A vertex of `owner` is within the caller's distance of an edge of `other`, not on it.
    NearMiss {
        layer: Layer,
        owner: Owner,
        vertex: u32,
        other: EdgeRef,
    },
}

impl Finding {
    /// A value to fill a list with before a call; the entries past [`Report::stored`] are not
    /// findings.
    pub const FILLER: Finding = Finding::TooFewVertices {
        owner: Owner::Boundary,
    };

    /// Whether this is a near miss, which does not fail the check.
    pub fn is_near_miss(&self) -> bool {
        matches!(self, Finding::NearMiss { .. })
    }
}

/// Why nothing was checked. Each leaves the list empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// More than [`MAX_SECTORS`] sectors.
    TooManySectors,
    /// More than [`MAX_VOLUMES`] volumes.
    TooManyVolumes,
    /// A list longer than [`MAX_LIST`].
    ListTooLong,
    /// A near-miss distance over [`MAX_NEAR_MISS`].
    NearMissTooLarge,
    /// A ring of more than [`MAX_RING_VERTICES`] vertices.
    RingTooLong { owner: Owner },
    /// More than [`MAX_VERTICES`] vertices in all.
    TooManyVertices,
    /// A latitude beyond [`MAX_LAT`] or a longitude beyond [`MAX_LON`].
    CoordinateOutOfRange { owner: Owner, vertex: u32 },
    /// Edge `vertex` spans more than half a turn of longitude: a volume across the antimeridian.
    Antimeridian { owner: Owner, vertex: u32 },
    /// More than [`MAX_ALTITUDES`] distinct altitudes.
    TooManyAltitudes,
    /// A layer with more than [`MAX_PIECES`] pieces.
    TooManyPieces,
}

/// The result of a check. `Pass` only when there are no findings other than near misses and
/// nothing was left unchecked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    Unchecked(Refusal),
}

/// What a call found. `blocking` and `near_misses` count every finding, stored or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Report {
    pub verdict: Verdict,
    /// How many findings the list holds, its first entries.
    pub stored: usize,
    /// How many findings were found and not stored.
    pub overflow: usize,
    /// Findings that fail the check.
    pub blocking: usize,
    /// Near misses.
    pub near_misses: usize,
    /// Whether the layer check ran. It does not run while a ring has a fault, as an unsound
    /// ring would only add findings that follow from it.
    pub tiling_checked: bool,
}

/// A ring ready to check: its owner, vertices, altitudes and orientation.
// A7.2: cold struct, size guard waived
pub(crate) struct Work<'a> {
    pub(crate) owner: Owner,
    pub(crate) pts: &'a [Point],
    pub(crate) floor_ft: i32,
    pub(crate) ceiling_ft: i32,
    pub(crate) ccw: bool,
}

/// Checks that `input.sectors` tile `input.boundary`. `near_miss` is the distance in 10^-7
/// degrees for a [`Finding::NearMiss`] (0 for none). The findings go into `out`, the first of
/// them in the documented order; the rest are counted in the report.
pub fn check(input: &Input<'_>, near_miss: u32, out: &mut [Finding]) -> Report {
    check_with(input, near_miss, true, out)
}

/// The same check without the range prefilters: every pair of edges and every edge and vertex
/// is tested. It gives the same report and findings as [`check`], only slower; it is here so a
/// test can compare the two.
#[doc(hidden)]
pub fn check_unfiltered(input: &Input<'_>, near_miss: u32, out: &mut [Finding]) -> Report {
    check_with(input, near_miss, false, out)
}

fn check_with(input: &Input<'_>, near_miss: u32, filtered: bool, out: &mut [Finding]) -> Report {
    let mut sink = Sink::new(out);
    match run(input, near_miss, filtered, &mut sink) {
        Ok(tiled) => sink.report(tiled),
        Err(refusal) => Report {
            verdict: Verdict::Unchecked(refusal),
            stored: 0,
            overflow: 0,
            blocking: 0,
            near_misses: 0,
            tiling_checked: false,
        },
    }
}

fn run(
    input: &Input<'_>,
    near_miss: u32,
    filtered: bool,
    sink: &mut Sink<'_>,
) -> Result<bool, Refusal> {
    count_limits(input, near_miss, sink.room())?;
    let mut rings = build_rings(input);
    for w in &rings {
        if w.pts.len() > MAX_RING_VERTICES {
            return Err(Refusal::RingTooLong { owner: w.owner });
        }
    }
    ring::total_vertices(&rings)?;
    ring::range_and_meridian(&rings)?;
    let mut faulted = false;
    for w in &mut rings {
        faulted |= ring::check_ring(w, sink);
    }
    duplicate_ids(&rings, sink);
    if faulted {
        return Ok(false);
    }
    tile::check_layers(&rings, near_miss, filtered, sink)?;
    Ok(true)
}

fn count_limits(input: &Input<'_>, near_miss: u32, room: usize) -> Result<(), Refusal> {
    if input.sectors.len() > MAX_SECTORS {
        return Err(Refusal::TooManySectors);
    }
    let volumes: usize = input.sectors.iter().map(|s| s.volumes.len()).sum();
    if volumes > MAX_VOLUMES {
        return Err(Refusal::TooManyVolumes);
    }
    if room > MAX_LIST {
        return Err(Refusal::ListTooLong);
    }
    if near_miss > MAX_NEAR_MISS {
        return Err(Refusal::NearMissTooLarge);
    }
    Ok(())
}

/// The boundary, then every volume of every sector, sectors in order of id.
fn build_rings<'a>(input: &Input<'a>) -> Vec<Work<'a>> {
    let mut order: Vec<&Sector<'a>> = input.sectors.iter().collect();
    order.sort_by_key(|s| s.id);
    let mut rings = Vec::from([Work {
        owner: Owner::Boundary,
        pts: input.boundary.ring,
        floor_ft: input.boundary.floor_ft,
        ceiling_ft: input.boundary.ceiling_ft,
        ccw: true,
    }]);
    for s in order {
        for (i, v) in s.volumes.iter().enumerate() {
            rings.push(Work {
                owner: Owner::Volume {
                    sector: s.id,
                    volume: ix(i),
                },
                pts: v.ring,
                floor_ft: v.floor_ft,
                ceiling_ft: v.ceiling_ft,
                ccw: true,
            });
        }
    }
    rings
}

/// One finding for each sector id that an earlier sector already has.
fn duplicate_ids(rings: &[Work<'_>], sink: &mut Sink<'_>) {
    let mut ids: Vec<u32> = Vec::new();
    for w in rings {
        if let Owner::Volume { sector, volume: 0 } = w.owner {
            ids.push(sector);
        }
    }
    for pair in ids.windows(2) {
        if let [a, b] = pair {
            if a == b {
                sink.push(Finding::DuplicateSectorId { sector: *a });
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod work_tests {
    use super::*;
    use alloc::vec;

    fn p(lon: i32, lat: i32) -> Point {
        Point { lat, lon }
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<Point> {
        vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)]
    }

    /// The counts of what reached the exact tests, for one layer.
    fn tested(
        boundary: &[Point],
        sectors: &[(u32, Vec<Point>)],
        near: u32,
        filtered: bool,
    ) -> sink::Tested {
        let vols: Vec<[Volume<'_>; 1]> = sectors
            .iter()
            .map(|(_, r)| {
                [Volume {
                    ring: r,
                    floor_ft: 0,
                    ceiling_ft: 1000,
                }]
            })
            .collect();
        let secs: Vec<Sector<'_>> = sectors
            .iter()
            .zip(vols.iter())
            .map(|((id, _), v)| Sector {
                id: *id,
                volumes: v,
            })
            .collect();
        let input = Input {
            boundary: Volume {
                ring: boundary,
                floor_ft: 0,
                ceiling_ft: 1000,
            },
            sectors: &secs,
        };
        let mut out = vec![Finding::FILLER; 64];
        let mut sink = Sink::new(&mut out);
        assert_eq!(run(&input, near, filtered, &mut sink), Ok(true));
        sink.tested
    }

    fn t(crossings: usize, splits: usize, near: usize) -> sink::Tested {
        sink::Tested {
            crossings,
            splits,
            near,
        }
    }

    // REQ: OA-ASP-082
    #[test]
    fn touching_squares_reach_the_exact_tests_in_the_pinned_numbers() {
        // 12 edges give 66 pairs; 6 distinct vertices give 72 edge and vertex tests. Pairs and
        // vertices that touch at the end of a longitude or latitude range must still be tested.
        let b = rect(0, 0, 20, 10);
        let s = vec![(1, rect(0, 0, 10, 10)), (2, rect(10, 0, 20, 10))];
        assert_eq!(tested(&b, &s, 3, false), t(66, 72, 32));
        assert_eq!(tested(&b, &s, 3, true), t(37, 26, 0));
    }

    // REQ: OA-ASP-082
    #[test]
    fn a_gap_corner_to_corner_reaches_the_near_test_at_the_range_ends() {
        // The corner (10, 10) is at the lower end of the longitude and latitude range of the
        // other square's box grown by 2, and the corner (12, 12) at the upper end of the first's.
        let b = rect(0, 0, 30, 22);
        let s = vec![(1, rect(0, 0, 10, 10)), (2, rect(12, 12, 30, 22))];
        assert_eq!(tested(&b, &s, 2, false), t(66, 120, 64));
        assert_eq!(tested(&b, &s, 2, true), t(24, 28, 4));
    }

    // REQ: OA-ASP-082
    #[test]
    fn a_gap_beside_reaches_the_near_test_at_the_longitude_ends() {
        let b = rect(0, 0, 30, 10);
        let s = vec![(1, rect(0, 0, 10, 10)), (2, rect(12, 0, 30, 10))];
        assert_eq!(tested(&b, &s, 2, false), t(66, 96, 48));
        assert_eq!(tested(&b, &s, 2, true), t(30, 28, 8));
    }
}
