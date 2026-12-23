# Data provenance

Raw downloads are kept outside the repository in `../openatca-data/raw/` and are never
committed. Each entry records where it came from and its SHA-256.

| Cycle | Source | File | SHA-256 | URL |
|---|---|---|---|---|
| 2026-10-29 | NASR 28-day subscription, CSV edition | `NASR_CSV_29_Oct_2026.zip` | `60b072454319f166797c5f4667520e4cf9c54d2e4e5faffbcdbae846aea276da` | https://nfdc.faa.gov/webContent/28DaySub/extra/29_Oct_2026_CSV.zip |
| 2026-10-29 | CIFP (ARINC 424-18) | `CIFP_261029.zip` | `e3ff2b31a4f6ad3eda1342b83ada1ae399aae7bd8c1e67f3cacd5b288b5e141d` | https://aeronav.faa.gov/Upload_313-d/cifp/CIFP_261029.zip |
| n/a | GeographicLib geodesic test set (MIT, C. F. F. Karney) | `GeodTest-short.dat.gz` | `31d376e8158f7af26277d887d7a1e7726e14d172db5a848a1730dd4886ab6121` | https://downloads.sourceforge.net/project/geographiclib/testdata/GeodTest-short.dat.gz |
| n/a | NIST CAVP SHA byte-oriented test vectors | `shabytetestvectors.zip` | `929ef80b7b3418aca026643f6f248815913b60e01741a44bba9e118067f4c9b8` | https://csrc.nist.gov/CSRC/media/Projects/Cryptographic-Algorithm-Validation-Program/documents/shs/shabytetestvectors.zip |
| 2026-10-01 | NASR 28-day subscription, CSV edition | `NASR_CSV_01_Oct_2026.zip` | `8e42286d8af8350097397e6337a1b0d922f22b0c0e331f6142e8e1210f6828f4` | https://nfdc.faa.gov/webContent/28DaySub/extra/01_Oct_2026_CSV.zip |
| 2026-10-01 | CIFP (ARINC 424-18) | `CIFP_261001.zip` | `6a84a58d92c598b8effe7daabb85443e90ac216ccc148890df8f13590e5c1b8b` | https://aeronav.faa.gov/Upload_313-d/cifp/CIFP_261001.zip |
| n/a | JSONTestSuite `test_parsing` (MIT, N. Seriot), repository commit `1ef36fa01286573e846ac449e8683f8833c5b26a` | `raw/jsontestsuite/test_parsing/` (extracted; archive SHA-256 `8de9d8a03e96d7f242f8043341537594d20c922f35e972f089a0f4f345a9a1b0`) | see SOURCE.md there | https://codeload.github.com/nst/JSONTestSuite/tar.gz/refs/heads/master |
| 2024-2025 | FAA Minimum Vectoring Altitude (17 facilities, FUS3 and FUS5) and center MIA (ZAU TAV) charts, AIXM 5.1 XML and PDF | `raw/mva/` | see `SHA256SUMS` there | https://aeronav.faa.gov/MVA_Charts/aixm/ and https://aeronav.faa.gov/MVA_Charts/pdf/ |
| 2026-01-22 | FAA Order JO 7110.65BB with Changes 1 to 3 (CHG 2 of 22 Jan 2026), Air Traffic Control | `raw/standards/faa-jo-7110-65bb/7110.65BB_Bsc_w_Chg_1_2_3.pdf` | `f91f7aea144ad9c8ac12a5c9106d113e1403c79e9ec4f4b5815cd7c05b48114e` | https://www.faa.gov/documentLibrary/media/Order/7110.65BB_Bsc_w_Chg_1_2_and_3_dtd_7-9-26_Final.pdf |
| 2025-06-12 | FAA Order JO 7360.1K, Aircraft Type Designators (418 pages; the wake category of each designator, `tools/gen_wake_types.py`) | `raw/standards/faa-jo-7360-1k/FAA_Order_JO_7360.1K_Aircraft_Type_Designators.pdf` | `64a709bf8863e177c3daffade253aa6362519186ba807943165f68490ee0c8fe` | https://www.faa.gov/documentLibrary/media/Order/FAA_Order_JO_7360.1K_Aircraft_Type_Designators.pdf |

The NASR server returns 503 to clients without a browser-like User-Agent.

## Web demo sector and flight plans (derived)

`validation/demo-cut/denver-sector-1.oads` (20,051 bytes, SHA-256 `ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf`) is derived from the NASR cycle of 29 Oct 2026
(`NASR_CSV_29_Oct_2026.zip`, SHA-256 in the table above: fixes `FIX_BASE`, navaids `NAV_BASE`, airports `APT_BASE`, airways
`AWY_SEG_ALT`, the Denver Center boundary `ARB_SEG`, preferred routes `PFR_BASE` and coded departure routes `CDR`), the pinned adsb.lol hour
(`validation/real-hour/PIN`, unpacked SHA-256 `2d79f793c2cfd4e9e2c32c897b0e4e2659668eaf5ad7cb79157fb93c6fce5354`) and the traffic cut
(`validation/demo-cut/denver-evaluation-sector-1.oadc`, SHA-256 `5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209`). It is built
by `python3 -I .github/scripts/demo_sector.py build NASR_ZIP OAF CUT VRS TYPES OUT` (standard library only, same bytes every run; `check` rebuilds
and compares). The FAA data in it is a US government work (17 USC 105); the aircraft addresses and tracks behind the plans are adsb.lol data
under ODbL 1.0, so the asset follows the cut's licence. Nothing in it comes from VATSIM, SimAware, vNAS, adsbdb or OpenSky.

The aircraft type (237 of the 257 aircraft have one: the `t` field of the adsb.lol archive's own trace of each, in `validation/demo-cut/denver-types-1.csv`, ODbL 1.0, made by `.github/scripts/demo_types.py` from the two archive parts; the standing data is the fallback and adds none) and the airports of a callsign (205 callsigns have a route, 86 plans take an end from it)
come from the Virtual Radar Server standing data, `github.com/vradarserver/standing-data`, commit `dac8943ecfd7ebe57b188f222339841e260ede1f` (2 Dec 2026),
licence CC0 1.0 (its `LICENSE`). The checkout is in `openatca-data/raw/vrs-standing-data`; `demo_sector.py` refuses any other commit. Its `aircraft/`
files give the type designator by ICAO address and its `routes/` files the airports of a callsign. Where a callsign has several legs, the leg
is the one the recorded track fits; a leg that disagrees with an end seen in the hour is thrown away (`docs/UNKNOWNS.md`, UK-011). The altitude of a plan is the recorded level for the 104 aircraft that stay within 1,000 ft of one altitude in the circle, and is not known for the other 153.

## Terms

FAA aeronautical data is public. The CIFP customer agreement obliges recipients to notify their
own users of reported CIFP errors and to report CIFP errors they discover to FAA Aeronautical
Information Services. See `docs/M0_DESIGN.md`, "Obligations from the data".

## ADS-B data from adsb.lol

Contains airplane data from [adsb.lol](https://adsb.lol) licensed under ODbL 1.0. The recorded
hour used by the whole-NAS check and the web demo (`validation/real-hour/`) and the excerpt in
`testdata/adsblol/` come from adsb.lol's globe history; the licence text is in
`testdata/adsblol/LICENSE`. adsb.lol agreed on 30 Nov 2026 that the excerpt may be kept in this
repository.

## NOAA MRMS precipitation (weather on the scope)

`testdata/noaa-mrms/` holds one NOAA MRMS merged reflectivity composite (valid 2026-12-20 23:58:42Z, 2 MB), fetched
unchanged from NOAA's public open data bucket on 21 December 2026 (URL, SHA-256 and what it holds in
`testdata/noaa-mrms/README.md`). `crates/oa-wx` tests decode it. It is NOAA data, not FAA data and not SWIM; the
live feed itself (a file every two minutes) is read by the caller of the crate and is never put in this repository.

## Generated radar site grid (no external data)

The multi-site simulation (`oa-sensorsim --grid <spacing_nm>`, `crates/oa-sensorsim/src/grid.rs`)
lays a hexagonal grid of en-route radars over the conterminous US. Nothing in it is downloaded
or taken from FAA data: the lattice, the 52-vertex CONUS outline (hand-written, accurate to
roughly 0.1 degree), the seeded registration biases (within 100 m and 0.1 degree), the 12 s
rotation period, the 200 NM coverage, the 30 m antenna height and the optional 12 terminal sites
(4.8 s, 60 NM, at busy-airport coordinates rounded to 0.01 degree) are all stated choices, the
unsourced ones marked `GUESS` in the source. The default spacing is 70 NM, 543 sites. A run
writes the grid to `sites.tsv` next to the per-site CAT048 files; the same spacing and seed
always give the same grid.
