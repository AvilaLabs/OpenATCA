# oa-sensorsim

`oa-sensorsim` simulates a rotating radar over aircraft paths and writes its plots (CAT048 and a
CSV with scoring labels). It exists so that tracking and fusion are not tested only against tidy
plots. It is not a substitute for real radar data, and none of its numbers has been fitted to any.

## Where the flight paths come from

The truth is `oa-truth` run on an OAF1 clip of ADS-B reports. Such a clip can come straight from
recorded ADS-B: `oa-adsb-clip` (crate `oa-adsb`) writes one from adsb.lol `globe_history` day
archives ([ADSB_PAYLOAD.md](../../docs/ADSB_PAYLOAD.md)). So the paths of a run over a real clip
are real recorded flights (smoothed and gap-checked by `oa-truth`), and only the radar is
simulated. The test suite uses synthetic paths with known geometry; the run over a real ZAU clip is
`tests/real.rs`, ignored unless `OPENATCA_SENSORSIM_CLIP` names a clip.

## What the sourced profiles do

`MSSR_EUROCONTROL_1997`, `MODE_S_ATC302` and `SSR_CD2_ATC302` carry the numbers of
docs/BENCHMARKS.md 3.1 and nothing else: range and azimuth noise, range quantum, altitude
resolution, detection, false and split rates, plus the site's bias, coverage, 4/3-earth line of
sight, Mode A/S identity and independent misses. Their output is pinned byte for byte
(`tests/identity.rs`, `tests/sim.rs`).

## Realism: opt-in failure patterns

Each effect is a field of `Realism`, which is a field of the profile; `Realism::OFF` (what the
three sourced profiles use) turns all of them off. Each effect draws from its own random stream,
so turning one on does not change another's plots.

| Effect | What it does | Parameters |
|---|---|---|
| `Fade` | Misses in runs: a two-state (Gilbert-Elliott) chain per aircraft, stepped once per revolution in coverage; the detection is the good state | mean fade length (scans), long-run Pd |
| `PdRange` | Detection falls with range: factor 1 to a knee, then linear to an edge factor at the coverage range | knee (fraction of coverage), edge factor |
| `cone_elev_deg` | Cone of silence: no detection above this elevation (at it, seen) | degrees |
| `TerrainMask` | Terrain masking as a horizon map by azimuth sector (at the horizon, seen). No terrain source is in the crate: a viewshed over a terrain model has to fill the table | horizon elevation per sector |
| `GroundClutter` | Primary-radar echo: fixed clusters of false plots near the site | clusters, mean plots per scan, size (sigma, m), range limit |
| `WeatherClutter` | Primary-radar echo: cells of false plots drifting with a wind (east-north, from the run's first revolution) | cells, mean plots, size, wind |
| `AnomalousProp` | Primary-radar echo: fixed long-range patches present in a revolution with a probability | patches, probability, mean plots, size, range band |
| `Fruit` | Secondary-radar false target: replies to other interrogators that survive the defruiter; each is a plot at a random range and azimuth carrying a real aircraft's Mode A code, labelled not real | mean plots per scan after the defruiter |
| `RingAround` | Secondary-radar false target: a close aircraft's plot is copied at its range over adjacent azimuths, with its codes; the mean number of copies is `plots_at_zero * (1 - suppression) * (1 - range / max_range)`, zero at and beyond `max_range` | range limit, copies at zero range, side-lobe suppression, azimuth spread |
| `Reflector` | A flat surface facing the radar: a real plot between radar and surface also appears at its mirror image (own time, own detection, the real aircraft's codes) | azimuth, range, half width, Pd |
| `Garble` | A Mode A/C plot overlapping another Mode A/C plot in range and azimuth (both inclusive) has its Mode A code corrupted, its altitude moved 1 to 5 quanta, the G bit set; the chance rises with the number of overlapping neighbours | range window, azimuth window, base rate, rate per neighbour, share of Mode S replies that are Mode A/C |
| `Drift` | Slow drift of the registration bias, linear from the site's epoch | range m/h, azimuth deg/h |
| `time_jitter_s` | Normally distributed jitter of the plot's time of applicability | sigma (s) |

Garble applies only to Mode A/C replies. A plot with no Mode S address is one. A Mode S aircraft's
reply is one with the chance `mode_s_ac_share` (Mode S aircraft answering Mode A/C interrogations);
otherwise it is a selectively interrogated Mode S reply, which neither garbles nor garbles others.
The Mode S address is never corrupted; only the Mode A code and the altitude are.

The clutter effects (`GroundClutter`, `WeatherClutter`, `AnomalousProp`) are primary-radar echoes. A
secondary radar receives transponder replies and does not see them, so `realistic_mssr` has them
off; they are kept for a primary-radar profile.

Two sites with different `bias_range_m` / `bias_az_deg` misalign the same aircraft by exactly the
difference of their biases (`tests/realism.rs`).

Plots carry a kind and a scoring label. `KIND_TRUE` and `KIND_SPLIT` name the aircraft; `KIND_FALSE`,
`KIND_CLUTTER`, `KIND_GHOST`, `KIND_FRUIT` and `KIND_RING` have `truth_addr = NONE_ADDR` and zero true range and azimuth. A
ghost or ring-around plot still carries the real aircraft's codes and Mode S address, as a reflected reply does; a FRUIT plot carries a real aircraft's Mode A code only.
`garbled` marks plots whose code was corrupted.

## `realistic_mssr`

`realistic_mssr` (`--profile realistic_mssr` on the binary) is `MSSR_EUROCONTROL_1997` with every
effect on. A value is either cited or marked GUESS; a GUESS is a plausible magnitude for exercising
a tracker, not a measurement, and should be replaced by a measured value before any claim rests on
it.

| Setting | Value | Source |
|---|---|---|
| Long-run Pd under fades | 0.97 | ICAO SURICG/6 IP/04 Table 1, ">97%" (docs/BENCHMARKS.md 3.1) |
| Mean fade length | 3 scans | GUESS: no published run length found; only that misses are not independent |
| Range curve | knee at 0.7 of coverage, 0.85 at the edge | GUESS: the standard asks >97% inside coverage and gives no roll-off |
| Cone of silence | 45 degrees | GUESS: depends on the antenna; no source found |
| Terrain | none | no terrain source in the crate (hook only) |
| Ground, weather, anomalous-propagation clutter | off | primary-radar echoes, not seen by a secondary radar |
| FRUIT residual | 0.2 plots per scan | GUESS: the mechanism is in ICAO Doc 9684; no rate was taken from it |
| Ring-around | within 20 km, 2.0 copies at zero range, 90% suppressed, 3 degrees either side | GUESS: same |
| Reflector | 135 degrees, 6 km, half width 800 m, ghost Pd 0.3 | GUESS |
| Garble range window | 3042.9 m (20.3 us x c / 2) | ICAO Annex 10 Vol IV: the framing pulses F1 and F2 of a Mode A/C reply are 20.3 us apart |
| Garble azimuth window | 2.4 degrees | GUESS: a typical SSR beamwidth, not checked against a data sheet |
| Garble rates | 0 with no neighbour, 0.5 per overlapping neighbour; Mode S share 0 (not a Mode S sensor) | GUESS |
| Registration drift | 5 m/h range, 0.005 degree/h azimuth | GUESS |
| Time jitter sigma | 0.212 s (0.3 / sqrt 2) | EUROCONTROL-SPEC-0147 (ESASSP) R6: relative time of applicability of two aircraft within 0.3 s RMS (docs/BENCHMARKS.md 3.1); two independent jitters differ by sqrt 2 times one, so this is the bound, not a measured jitter |
| Range and azimuth noise, false 0.1%, split 0.3%, Mode A and C detection | as `MSSR_EUROCONTROL_1997` | docs/BENCHMARKS.md 3.1 |

The site's own bias, coverage and split geometry have no sourced value and no default; every run
states them.

## One clip, two profiles

`tests/realism.rs::the_old_profile_and_the_realistic_one_on_the_same_clip` runs 24 synthetic
aircraft for 1 200 s at one site (bias 40 m and 0.05 degree, seed 99):

| | `MSSR_EUROCONTROL_1997` | `realistic_mssr` |
|---|---|---|
| true / false / split plots | 4973 / 6 / 17 | 4860 / 6 / 16 |
| clutter / ghost plots | 0 / 0 | 0 / 14 |
| FRUIT / ring-around plots | 0 / 0 | 42 / 2 |
| miss runs of 1, 2, 3, 4, 5+ scans | 134, 7, 0, 0, 0 | 35, 18, 11, 9, 16 |
| garbled plots | 0 | 53 |

Miss runs count scans in which an aircraft that a perfect radar would have seen has no true plot,
cone-of-silence and range losses included.
