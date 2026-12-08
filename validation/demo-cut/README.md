# The web demo's traffic: Denver evaluation sector 1

contains airplane data from adsb.lol licensed under odbl 1.0

This is a derived database of the pinned real hour (`validation/real-hour/`, adsb.lol, 17 November 2026, 21:00 to 22:00 UTC), so the
licence of the source applies (`LICENSE`, ODbL 1.0: attribution and share-alike).

| | |
|---|---|
| Asset | `denver-evaluation-sector-1.oadc` (OADC1, layout in `.github/scripts/demo_cut.py`) |
| Made by | `python3 -I .github/scripts/demo_cut.py build <unpacked hour .oaf> validation/demo-cut/denver-evaluation-sector-1.oadc`, the same bytes every run; `check` rebuilds and compares |
| Circle | 80 NM around 39.40 N, 104.90 W ("OpenATCA evaluation sector 1", evaluation geometry, not an FAA sector) |
| Rule | airborne, altitude at or above 9,000 ft, inside the circle, a ground speed and a track, and the most common callsign of the aircraft matches `^[A-Z]{3,6}[0-9]{1,4}[A-Z]{0,2}$` (airline and military callsigns) |
| Rows | 26,765 reports of 257 aircraft in 270 visits (a silence of over 60 s inside the circle starts a visit); 50 further aircraft in the circle are hidden by the callsign rule (general aviation) |
| Slots | each visit has one of 128 slots; a slot is reused no sooner than 120 s after its last report |
| Source | SHA-256 of the unpacked hour `2d79f793c2cfd4e9e2c32c897b0e4e2659668eaf5ad7cb79157fb93c6fce5354` |
| SHA-256 of the asset | `5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209` |

The loader (`crates/oa-demo-engine`, `from_demo_cut`) refuses any other bytes, and the engine holds every row to the 9,000 ft floor
that the screen states. No FAA-derived data is in the asset. `denver-evaluation-sector-1.oadc.json` records the rule, the counts and both hashes.

## Base map

The map of the cut alone is the Colorado state line and nothing else (the demo with its sector does not draw it). Colorado's boundary is defined by law as the parallels 37 degrees N and
41 degrees N and the meridians 102 degrees 03 minutes W and 109 degrees 03 minutes W, so its five corners (the ring closes on
the first) are 37 N 109.05 W, 41 N 109.05 W, 41 N 102.05 W, 37 N 102.05 W, 37 N 109.05 W (`denver_map` in
`crates/oa-demo-engine/src/shell/cut.rs`, pinned by a test to those values). No airport or other point is drawn: none comes from
memory, and a public-domain airport source has not been chosen.

## Sector and flight plans

`denver-sector-1.oads` (OADS1) is a second asset made for this cut: our own sector inside the Denver Center boundary, the fixes and airways drawn on
the scope, the neighbour names, and one synthetic flight plan for each of the 257 aircraft. It is built by `python3 -I .github/scripts/demo_sector.py build
NASR_ZIP OAF CUT VRS TYPES OUT` from the NASR cycle of 29 Oct 2026 (a US government work), the unpacked hour and `denver-evaluation-sector-1.oadc`; `check` rebuilds and
compares. `denver-sector-1.oads.json` records the counts and every input hash, and `PIN` carries the asset's. The sector is ours and not an FAA sector;
the plans are synthetic and were never filed; the aircraft type comes from the adsb.lol archive's own `t` field (`denver-types-1.csv`) and the airports of a callsign from the Virtual Radar Server standing data (CC0, commit `dac8943ecfd7ebe57b188f222339841e260ede1f`) where it has them (`docs/UNKNOWNS.md` UK-011). It follows this cut's licence, since the plans
are keyed by aircraft addresses and tracks from adsb.lol.

## Terrain

`denver-terrain-1.oadt` (OADT1, 638,944 bytes) is the terrain warning's data: the highest ground of each cell of 1/240 degree (15 arc-seconds) over 38 to 41 N and 107 to 103 W from twelve USGS 3DEP 1 arc-second
GeoTIFF tiles (public domain, credit USGS), in steps of 64 ft rounded up, and the 346 obstacles of 8,000 ft and above of the FAA Digital Obstacle File of Colorado (cycle of 27 Sep 2026, a US government work). It is built by
`python3 -I .github/scripts/demo_terrain.py build TILE_DIR DOF_ZIP OUT` (four minutes; `check` rebuilds and compares) and checked by `.github/scripts/test_demo_terrain.py`. `denver-terrain-1.oadt.json` records the counts and the SHA-256 of every
input, and `PIN` carries the asset's. The terrain is not traffic and carries no aircraft; it follows the licences of its sources.
