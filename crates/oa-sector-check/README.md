# oa-sector-check

An exact check that a set of sector volumes tiles a centre's airspace with no gap and no
overlap (tracker row w5-15, first slice). It is a core crate (`no_std`, no `unsafe`, no I/O, no
floats, no outside dependency), classes B1 and B7 of `docs/RULESET.md`. The caller passes plain
values in; this crate reads nothing. No product binary runs it, and there is no converter from
adaptation data yet.

- Coordinates are integer degrees x 10^7 (`i32` latitude and longitude); altitudes are integer
  feet, floor inclusive and ceiling exclusive. All arithmetic is exact (`i128`).
- An edge is the straight segment between its two vertices in the latitude/longitude plane. This
  is a planar check of the stored vertices, not of great-circle edges: an arc must already be
  vertices. A volume across the antimeridian is refused by name.
- A ring is checked for fewer than 3 vertices, a repeated vertex, zero area, self-intersection
  or self-touching, and a floor not below its ceiling.
- Per altitude layer, the counter-clockwise edges of the active volumes and the reversed edges
  of the boundary, each split at every vertex lying on it, must cancel in pairs. This is
  exactly "no gap, no overlap" (the argument is in `src/lib.rs`). Failures are reported as
  proper crossings, repeated edges (an overlap) and unmatched edges.
- A vertex within a caller-given distance of another volume's edge, without lying on it, is a
  near miss. It is reported apart and does not fail the check.
- Findings go into a caller-supplied list in a fixed order; those past its end are counted in
  `Report::overflow`. The verdict is `Pass` only with no finding but near misses and nothing
  left unchecked. Input over a limit, out of coordinate range or across the antimeridian is
  `Unchecked` with the reason, and the list is empty.

The limits are our own choices, not FAA values: 128 sectors, 512 volumes, 512 vertices in a ring,
2048 vertices in all, 32 distinct altitudes, 16384 split edges in a layer, a list of 1024
findings and a near-miss distance of one degree.
