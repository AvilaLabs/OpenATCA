# Measurement and simulation

## M2 — Benchmark truth (oa-truth)

### ADS-B reference trajectories (oa-truth)

- **OA-TRUTH-001** Reports are selected on NACp >= 8 (and at most 11), NIC >= 7, SIL 3 and, where
  the version is present, ADS-B version >= 2; a row failing one of these, carrying readsb's stale
  flag, or with a source other than ADS-B (MLAT, TIS-B, ADS-R, ...) is removed and counted under
  one named reason, and rows in always equal rows kept plus rows removed.
- **OA-TRUTH-002** Quality fields are carried forward within an aircraft for at most 60 s; a row
  with no NACp, NIC or SIL value that young is not truth and is counted as such.
- **OA-TRUTH-003** A report that `oa_adsb::jump_verdict` calls impossible from the last kept one
  (hard cap of the emitter category, reported ground speed, time gap, plus a 200 m allowance) is
  removed and counted as a jump and does not affect the track; five jumps in a row start a new leg
  instead of rejecting the rest of the flight.
- **OA-TRUTH-004** An aircraft splits into legs at readsb's new-leg flag (also when the flagged
  row is itself removed) and at a gap of more than 120 s between kept reports, not at exactly
  120 s; leg start, end, report count and address are readable.
- **OA-TRUTH-005** On a straight track with known noise (5 m per axis, 10 minutes) the
  smoothed position is under 4 m RMS from the true path and the velocity under 1.5 m/s RMS, the
  velocity points the right way, and the reported 95 % radius is above the real error and under 50 m.
- **OA-TRUTH-006** On a constant-rate turn (8 km radius, 200 m/s, 5 m noise) the smoothed
  position is under 6 m RMS and 20 m worst, and the velocity within 5 m/s.
- **OA-TRUTH-007** A leg 400 km long stays within 4 m RMS of the true path: the local frame adds
  no position error, and velocity is true east and north.
- **OA-TRUTH-008** Barometric altitude is not smoothed: exact at a report time, the linear
  interpolation between the bracketing reports otherwise, absent if either lacks it; vertical
  rate is the reported rate interpolated, else the altitude difference over a bracket of 2 s or more.
- **OA-TRUTH-009** There is no extrapolation: no truth before a leg's first or after its last
  report or between legs (no bracket), none inside a leg unless a real report lies within 10 s on
  both sides (gap; exactly 10 s is allowed), none for an unknown address, and an address differing
  only in the non-ICAO bit is a different aircraft.
- **OA-TRUTH-010** Truth whose 95 % horizontal radius exceeds the gate (50 m) is refused as too
  uncertain; the same track with precise reports, or a looser gate, is answered.
- **OA-TRUTH-011** Leave-one-out hides every fifth report of each leg, predicts it from the rest
  under the bracket rule and publishes N, mean, RMS, median, p95, p99 and max of the horizontal,
  cross-track, along-track and altitude residuals, the share of predictions under the gate and the
  share of hidden reports inside their predicted 95 % radius; on known noise the residuals have
  the expected size and the radius is honest; the measurement can be switched off.
- **OA-TRUTH-012** The same input gives the same truth and statistics bit for bit, in any input
  order, and one changed report changes the SHA-256 digest of the model.
- **OA-TRUTH-013** Aircraft are keyed by the full address word, so non-ICAO addresses stay
  separate from ICAO ones with the same 24 bits.
- **OA-TRUTH-014** Columns of different lengths and out-of-range configuration values are refused
  with a typed error, out-of-range coordinates are removed and counted, empty input gives an empty
  truth, and the gates are the design's values (NACp 8, NIC 7, SIL 3, version 2, 60 s, 120 s,
  10 s, 50 m).
- **OA-TRUTH-015** On the real ZAU ADS-B clip the accounting balances, the model's 95 % radius
  covers 85 to 99.5 % of hidden reports, the leave-one-out horizontal p95 is under the 50 m gate,
  nothing is answered before an aircraft's first report, and two builds are identical. Verified by a
  data run, not in CI.
- **OA-TRUTH-017** An aircraft flying 900 kt in a straight line and reporting 900 kt gives one
  continuous leg with no report removed as a jump, at 1 s and at 3 s between reports.
- **OA-TRUTH-018** A position jump of 2,782 kt in a 450 kt track is removed and counted, whether or
  not the reports carry a ground speed.
- **OA-TRUTH-019** Reports of the reserved addresses 0x000000 and 0xFFFFFF are removed as invalid
  and give no aircraft or leg; the same digits with the non-ICAO mark are kept.
- **OA-TRUTH-021** The quality values carried forward within an aircraft come only from rows that
  are in range, not stale and from an ADS-B source: a row from another source does not vouch for the
  ADS-B rows after it.
- **OA-TRUTH-022** Rows of one aircraft at one instant do not make the truth depend on input order. Two
  eligible reports (see OA-TRUTH-024) conflict when their squared horizontal distance exceeds 13.82
  (the 2-degree-of-freedom chi-square value at 99.9 %) times the sum of their squared per-axis
  sigmas, each the NACp 95 % radius over 2.4477; errors are assumed independent. A conflicting
  group is removed whole (counted as duplicate times); the rest are tried in the order of their
  content, so the same reports in any input order give the same truth and statistics. The 50 m
  limit gates the reference's output uncertainty only (OA-TRUTH-010), not this pair rule.
- **OA-TRUTH-020** The emitter category that sets the jump cap is taken only from reports that pass
  the quality rules and are kept, and a cap-raising one must persist (`oa_adsb::category_observe`):
  one report printing B7 or a reserved code does not let a 2,782 kt jump into truth, and a category
  printed by every report does raise the cap after three.
- **OA-TRUTH-024** Whether a same-time row takes part in the conflict check is decided by the full
  selection (coordinates, NACp, NIC, SIL, version, stale flag, source) against the carried quality as
  it was before the instant; an ineligible row is removed for its own reason and cannot veto a
  usable one.
- **OA-TRUTH-025** The result for same-time rows does not depend on their order in the input,
  including when one of them is ineligible.
- **OA-TRUTH-026** Same-time rows identical in position and NACp are collapsed before the conflict
  check, so 1,000 identical rows cost no pair evaluations beyond the rows themselves.
- **OA-TRUTH-027** More than 16 distinct eligible same-time rows of one aircraft are refused and
  counted under `oversized_same_time_group`; 16 are tested pairwise.
- **OA-TRUTH-028** Two NACp 8 reports 70 m apart at one instant (each inside its 92.6 m 95 % radius)
  are kept as one position measured twice.
- **OA-TRUTH-029** Two same-time reports far beyond the bound of OA-TRUTH-022 are quarantined.
- **OA-TRUTH-030** A mixed-NACp same-time pair is judged at its own bound: NACp 8 with NACp 10 is
  kept at 139 m and quarantined at 144 m (bound 141.5 m).
- **OA-TRUTH-031** A row removed as a jump does not change the carried quality: a following report
  that prints none gets the same selection and weight with or without the jump row.
- **OA-TRUTH-032** A low-quality row that is also a jump does not remove later usable reports; a
  low-quality row on the track still does.
- **OA-TRUTH-033** A `sigma_scale` or `accel_q` above 1e6 is refused at configuration (`BadConfig`): the
  covariance squares them and would overflow to infinity and NaN.
- **OA-TRUTH-034** A variance that is NaN or infinite has no horizontal radius: the query refuses it as too
  uncertain, the uncertainty statistics count it as a miss, and a leave-one-out prediction with a
  non-finite state or variance counts as not predicted. It is never zero uncertainty.
- **OA-TRUTH-041** A query whose converted latitude, longitude or velocity is not finite (a state past the
  frame's chart) is refused as too uncertain, never returned as a sample.
- **OA-TRUTH-043** A difference of two report times that does not fit an `i64` never panics: the builder
  splits the leg there, queries refuse it as no nearby report, and interpolation and the leave-one-out
  bracket treat it as no interval.
- **OA-TRUTH-044** A time difference is never saturated: where it can exceed an `i64` (the quality carry
  age, the query bracket, interpolation) the overflow reads as "not within", and the steps of one leg the
  smoother subtracts without a check never exceed `leg_gap_ms`.
- **OA-TRUTH-045** The retained `oa-sensorsim::clip::read_clip` consumer invokes `oa_truth::clip::read_clip`
  with a 4 GiB byte cap and a 50-million declared-row cap. With these caps, a larger clip is refused before
  payload reading and a frame whose header would exceed the running row cap is refused before decoding, with a
  typed `ClipError`. The shared reader takes its limits from the caller; they are not hard-coded API maxima.
- **OA-TRUTH-046** Proved (Kani, `clip_row_count_refuses_exactly_when_the_total_crosses_the_cap`,
  `clip_claim_rows_is_total`): the row count the clip reader accumulates from frame headers cannot wrap, and
  it refuses at the first frame whose exact running total is over the cap, and at no other.
- **OA-TRUTH-047** Of several accepted rows of one aircraft at one instant the builder keeps the one that
  carries the most fields, in the preference order barometric altitude, geometric altitude, vertical rate,
  ground speed, track (`preference` in `build.rs`; a row with a valid value earlier in the list wins), then
  by content. A row whose altitude is absent never wins over one whose altitude is valid, whatever the input
  order.
- **OA-TRUTH-048** Eligible rows of one instant with two valid barometric (or two valid geometric) altitudes
  more than `ALT_QUANTUM_FT` (25 ft) apart make the instant ambiguous: all its eligible rows are dropped,
  counted as `ambiguous_same_time_altitude`, and the instant is not truth; the pick is never arbitrary and
  does not depend on input order. Rows whose positions differ beyond their stated NACp are dropped and
  counted as `duplicate_time`.
- **OA-TRUTH-049** A state past the chart of the leg's frame (the antipode of its origin) is refused as too
  uncertain; no NaN velocity or position is returned as truth. The velocity conversion uses
  `oa_geo::aeqd::try_frame_velocity` and handles `None`.
- **OA-TRUTH-050** Every limit of `TruthConfig` is exact: NACp gate 1 to 11, NIC at most 11, SIL at most 3, version
  at most 7, carry time not negative and the other time gates positive and at most one day, floating settings
  finite and positive (the covariance ones capped), jump allowance zero or more, `jump_resync` at least 1,
  `min_leg_points` at least 3, `loo_stride` at least 2; each is accepted at the limit and refused one step beyond.
  `MAX_REPORTS` is 200 Mi reports, exactly that many are accepted and one more refused, and every `TruthError`
  has its message text.
- **OA-TRUTH-051** Rows of one instant: the kept row is the first in the order barometric altitude, geometric
  altitude, vertical rate, ground speed, track, whichever input order; geometric as well as barometric altitudes
  more than 25 ft apart make the instant ambiguous (25 ft is not), an absent one does not; every pair of distinct
  eligible positions is compared once and no pair twice.
- **OA-TRUTH-052** A report that fails on quality still sets the quality values the reports after it carry (a
  NACp of 7 is not forgotten, so the following reports without a NACp fail with it); one of several rows of an
  instant that fails does not.
- **OA-TRUTH-053** A leg whose reports pass 3,000 km (0.4709 rad of arc) from its first report is split there and
  counted under `frame_range`, at the first report past the limit and not before.
- **OA-TRUTH-054** The measurement sigma of a report is its NACp 95 % radius over 2.4477 times `sigma_scale`
  (checked on the forward covariance of the first report against the Kalman update); the shares of report times
  and interval midpoints under the gate count intervals up to and including twice the bracket (20 s), compare the
  radius at the midpoint (not at the earlier report), and are exact against the Kalman/RTS covariance.
- **OA-TRUTH-055** Queries: a radius exactly at the gate is truth, a velocity well past the speed envelope is
  not; the vertical rate is the interpolated reported rates when both are present, else the altitude difference
  over a bracket of at least 2 s, else absent; a leg's first whole millisecond rounds up and its last rounds down
  (before 1970 too); a leg with no reports has no start, end or count.
- **OA-TRUTH-056** Each quality gate passes at its limit and fails one step below (NACp 8 to 11, NIC 7, SIL 3,
  version 2); a row missing any one of NACp, NIC or SIL has no quality, a missing version is allowed; the NACp and
  NACv tables are the standard's values.
- **OA-TRUTH-057** Leave-one-out: positions 2, 7, 12 and so on of a leg are hidden; a leg with fewer than three
  reports left, a hidden report with no remaining report on a side, one more than 10 s away on either side, or a
  prediction with a non-finite state or variance is counted as not predicted and adds no residual; horizontal,
  along-track and cross-track residuals, the coverage test (residual against 2.4477 times the root of the predicted
  plus the report variance), the gate share and the altitude residual (time-weighted neighbours, all three
  present) equal values worked out from the filter equations; distributions are the signed mean, the RMS and the
  nearest-rank median, p95, p99 and maximum.
- **OA-TRUTH-058** The smoother's forward and smoothed states and full covariances, and the interpolated state and
  covariance between and at reports, equal the Kalman and Rauch-Tung-Striebel equations evaluated independently;
  the process noise is the white-jerk matrix element by element; the 3 x 3 inverse is exact and a singular or
  non-finite matrix has none.
- **OA-TRUTH-060** The clip reader's caps are 4 GiB and 50 million rows; a row total exactly at the cap is accepted
  and one past it refused; after the cap is crossed later frames change nothing; frames that are not messages are
  ignored; dropped records, undecodable payloads and a cut frame are each counted once; `ClipError` has its
  message texts.
- **OA-TRUTH-061** The truth digest hashes a float's IEEE bits through `oa_math::canon_nan`: two truths that differ
  only in the sign or payload of a NaN in any float column or setting have the same digest, and a truth that
  differs in a finite value does not.

## M2 — Benchmark harness (oa-bench): historical package context

- **OA-BENCH-091** The retained FIXM root classifier returns bounded categories for no root, an unsupported
  local name, a `MessageCollection` with a non-NAS namespace, and the supported NAS `MessageCollection`; it
  does not retain raw root names or namespace values. Current verification:
  `unsupported_fixm_roots_have_bounded_categories_without_retaining_names`
  (`crates/oa-fixm/tests/decode.rs:1690-1740`).

## M3 — Sensor simulation (oa-sensorsim)

Simulated secondary radar plots and injected ADS-B spoofs, generated from `oa-truth` (docs/M3_DESIGN.md
sections 1, 2 and 4). Error values are only those of docs/BENCHMARKS.md 3.1 "Simulated sensor inputs"; the
radar biases, split geometry and earth-radius factor have no sourced value and are parameters with no default.

- **OA-SIM-001** The generator is xoshiro256** seeded by SplitMix64, written from the published algorithms;
  both reproduce their published output sequences, streams for different (seed, aircraft, scan) words differ
  and repeat exactly, and uniform and normal draws have the right moments.
- **OA-SIM-002** Each named profile (`MSSR_EUROCONTROL_1997`, `MODE_S_ATC302`, `SSR_CD2_ATC302`) carries the
  tabulated values (range and azimuth sigma, quantum, altitude resolution, scan periods 4.8 s and 12 s,
  detection, Mode A, Mode C, false and split rates) and the simulated range and azimuth errors have the
  profile's sigma within 4% over more than 10 000 plots, with a mean consistent with zero.
- **OA-SIM-003** Range and azimuth bias are added exactly (with the random error set to zero, measured minus
  true equals the bias to 1e-9).
- **OA-SIM-004** A plot is made at the instant the beam azimuth equals the target azimuth: exactly the scan
  start plus the azimuth fraction of the period for a stationary target (to the nanosecond), and, for a moving
  target, at a time where the beam azimuth equals the azimuth of the truth position at that time (checked
  through the public truth query), inside the revolution, and not where a frozen-target solve puts it.
- **OA-SIM-005** Detection, false-plot and split-plot rates match the profile within 4.5 binomial standard
  deviations; false plots are uniform in area over the coverage disc and in azimuth, timed by the beam; split
  plots repeat the plot time and differ by the stated range and azimuth offsets.
- **OA-SIM-006** A target beyond the coverage range or below the 4/3-earth line of sight (effective-radius
  factor a site parameter) gets no plot and is counted by cause; the line-of-sight test matches the radio
  horizon formula 4.12 (sqrt h1 + sqrt h2) km.
- **OA-SIM-007** Altitude is quantised to 100 ft (Mode C) or 25 ft (Mode S) by the profile, and range to the
  1/8 NM grid for SSR CD-2.
- **OA-SIM-008** CAT048 output decodes with `oa-asterix` to the same plots within the element quantisation
  (range 1/512 NM, azimuth half of 360/2^16 degree, time 1/256 s plus the millisecond floor), with Mode A,
  flight level, address, SIM flag and target type, one block per scan.
- **OA-SIM-009** The same seed, truth and site give identical plots and identical CAT048 bytes; a different
  seed differs; an aircraft's plots do not depend on which other aircraft are in the truth.
- **OA-SIM-010** Each aircraft gets its own Mode A code (never 0000, 7500, 7600 or 7700); Mode S profiles put
  the aircraft address on the plot and non-Mode S profiles do not.
- **OA-SIM-011** An invalid site or profile (latitude, period, azimuth, coverage past the CAT048 range
  element, earth factor, non-finite bias, probability above one) is refused with a typed error, and a plot
  range past the CAT048 element is refused at encoding (see OA-SIM-024 and OA-SIM-025).
- **OA-SIM-018** On a real ZAU clip a terminal and an en-route radar produce plots whose CAT048
  output decodes, with a detection rate within one percentage point of the profile's. Verified by a
  data run, not in CI.
- **OA-SIM-019** The `oa-sensorsim` binary writes the plots (CSV and CAT048) of an OAF1 clip, gives the same
  bytes for the same arguments, and refuses to run without the bias, coverage and split parameters.
- **OA-SIM-020** Reading a clip drops only a record that cannot be read (position or flags out of range) and
  counts it; the other records of its frame are kept.
- **OA-SIM-023** Reading a clip that ends inside a frame (a partial header or a partial body) keeps the valid
  frames and counts the partial frame with the frames that did not decode.
- **OA-SIM-024** Encoding a plot whose azimuth is not finite or is outside 0 to 360 degrees, or whose range is
  not finite, is refused with a typed error; it is never encoded as north or zero. 360 degrees wraps to 0.
- **OA-SIM-025** Encoding a Mode A code above 0o7777 (other than the absent marker) is refused with a typed
  error; the code is never masked to its low 12 bits.
- **OA-SIM-026** A detection whose measured range or azimuth is not finite (an oversized profile sigma) gets
  no plot and is counted in `non_finite`. One whose measured range does not fit the CAT048 element (below zero, for an
  aircraft so near the antenna that the bias, the random error or the split offset takes it there, or past the last
  count) is as if that radar did not see it: it is left out alone, counted in `range_unfit` and printed for each site.
- **OA-SIM-027** A numeric option of `oa-sensorsim` that is NaN, infinite or not a number is refused with an
  error naming it.
- **OA-SIM-028** Ghost and drift legs are WGS-84 geodesics from the leg start (initial azimuth, distance = speed or
  rate times elapsed), also near a pole. The flat offset helper `offset_deg` is for sub-millisecond advances only: it
  returns `None` for an offset above 500 m, a start within 0.1 degrees of a pole or a non-finite input.
- **OA-SIM-029** `oa-sensorsim` reads its clip with the reader of `oa-truth` (OA-TRUTH-045): a clip over 4 GiB or
  one whose frame headers claim more than 50 million rows is refused with a typed message.
- **OA-SIM-030** The truth position at a crossing time is kept at any latitude when the time is a whole
  number of milliseconds (no offset is applied); a sub-millisecond remainder is applied flat, or, where the flat
  step refuses (within 0.1 degrees of a pole), by the geodesic direct problem. An aircraft above 89.9 degrees is
  detected by a site at 89.5 degrees.
- **OA-SIM-031** A radar site's `epoch_ns` outside half the signed 64-bit nanosecond range is refused by
  `simulate_radar` with `SimError::BadSite("epoch")`, and the scan index, the scan start and the beam
  azimuth use checked or widened arithmetic, so no epoch or window overflows.
- **OA-SIM-050** Every realism effect is opt-in and off in the three sourced profiles, whose CAT048
  bytes for a fixed clip and seed stay those recorded before the effects existed. Each effect draws
  from its own random stream, so turning one on changes no other effect's draws.
- **OA-SIM-051** Misses come in runs when a fade is set: a two-state chain per aircraft, stepped once
  per revolution in coverage, whose long-run detection probability and mean fade length in scans are
  its parameters. Detection can also fall with range: a factor of 1 out to a knee, then linear to an
  edge factor at the coverage range.
- **OA-SIM-052** A reflector (a flat surface facing the radar, with an azimuth, range and half width)
  gives a real plot between the radar and the surface a ghost at its mirror image, with its own beam
  time and its own detection chance. The ghost carries the real aircraft's codes and address.
- **OA-SIM-053** A target above the cone-of-silence elevation, or below the terrain horizon of its
  azimuth sector, is not detected and is counted as blind, not as in coverage; a target exactly at
  either limit is seen. The crate holds no terrain: the horizon table is filled by the caller.
- **OA-SIM-054** Only Mode A/C replies garble. A Mode A/C plot whose reply overlaps another Mode A/C
  reply within the range and azimuth windows (both inclusive, across north too) is garbled with a
  chance that rises with the number of overlapping replies: its Mode A code is corrupted, its
  altitude moved by 1 to 5 quanta and its G bit set. A Mode S aircraft replies in Mode A/C at a stated
  share; its other replies neither garble nor count as overlapping. The address is never corrupted.
- **OA-SIM-055** False targets come from their physical sources, not uniformly. For a secondary
  radar: replies to other interrogators left after the defruiter (a real aircraft's Mode A code at a
  random range and azimuth), and side-lobe ring-around (a close aircraft's plot copied at its range
  over adjacent azimuths, falling to none at a stated range). For a primary radar only: ground
  clusters near the site, weather cells drifting with a wind, and anomalous-propagation patches.
- **OA-SIM-056** Two sites with different registration biases place the same aircraft apart by
  exactly the difference of their biases; a drift adds range and azimuth error growing linearly from
  the site's epoch.
- **OA-SIM-057** Timing jitter moves each true plot's time of applicability by a normally
  distributed amount of the stated sigma and changes nothing else; the plots stay in time order.
- **OA-SIM-058** Every plot that is not a detection of an aircraft (false, clutter, reflection
  ghost, defruiter residue, ring-around) is labelled as no aircraft for scoring, with no true range or
  azimuth.
- **OA-SIM-059** The `realistic_mssr` profile is the MSSR_EUROCONTROL_1997 profile with every
  secondary-radar effect on and the primary-radar clutter off. Each value cites a public source beside
  it or is marked GUESS with the reason, and the crate README lists them all with their sources.
- **OA-SIM-060** A realism value that is not finite or is outside its stated range is refused by
  `simulate_radar` with `SimError::BadSite` naming the field; the edge values are accepted.
- **OA-SIM-061** On one fixed clip and seed, the plot counts by kind, the miss-run histogram and the
  garbled count of the independent-miss profile and of `realistic_mssr` are pinned: the realistic
  profile has misses in runs of three or more scans, ghosts, defruiter residue and garbled plots, and
  the independent-miss profile has none of the last three.
- **OA-SIM-062** The generated radar grid is a hex lattice at a stated spacing over an approximate
  CONUS outline, using no external data. Each site has a unique SAC/SIC (never 0/0), a bias drawn
  from its seed within stated bounds, and a stated period and range; the same seed gives the same
  grid. At the default spacing every sampled point of the outline at FL100 and above is seen by at
  least two sites, allowing for earth curvature and the cone of silence. A grid run builds truth
  once and writes, per site, its CAT048 and labelled plots, plus one site table.
- **OA-AST-025** A compound item kept as raw bytes may have a primary subfield whose last octet sets no bit
  (real trackers write one in I062/390) and goes back as it came; a compound item with no subitem is still
  refused; in a compound item decoded into fields the trailing zero octet is refused, naming its byte.
- **OA-AST-026** An identification (I021/170, I048/240, I062/380 subitem 2) of six zero octets, which real
  radars send for "none", is kept raw and round-trips with the typed field empty; any other code outside the
  six-bit set is still refused.
- **OA-AST-114** CAT034 (monoradar service messages, Ed 1.29) decodes and encodes the data source,
  message type (1 north marker, 2 sector crossing, others kept as sent), time of day, sector number
  and antenna rotation period; its other items come back as the bytes put in. A record with the
  compound system status items I034/050 or I034/060 is refused, never half read.
- **OA-AST-115** The non-allocating CAT048 walk gives the type (TYP, three bits) of I048/020 as `Cat048View::typ`, the
  same value the decoder reads (0 no detection, 1 single PSR, 2 single SSR, 3 SSR and PSR, 4 Mode S all-call, 5 Mode S
  roll-call, 6 all-call and PSR, 7 roll-call and PSR), and none for a record with no I048/020. A single PSR (1) is the primary-only plot of OA-TRK-469.
- **OA-AST-116** CAT020 (multilateration target reports, Part 14, read from the Ed 1.8 definition) decodes and encodes
  the data source (I020/010), the target report descriptor (I020/020, with its extension octets), the time of day
  (I020/140), the position in WGS-84 (I020/041, 180/2^25 degrees, bound to 90 and 180 degrees), the Cartesian position
  (I020/042), the track number (I020/161), the track status (I020/170), the Mode 3/A code (I020/070), the flight level
  (I020/090), the aircraft address (I020/220), the aircraft identification (I020/245), the geometric height (I020/105,
  6.25 ft) and the DOP, the position standard deviation and the geometric height standard deviation of I020/500. A
  value that does not fit its element is refused on encode.
  - **Tests.** `a_hand_built_report_decodes_to_its_values_and_encodes_back`,
    `the_cartesian_position_the_dop_and_the_height_deviation_decode_from_written_bytes`,
    `the_encoder_refuses_a_value_that_does_not_fit_its_element` and
    `a_record_with_every_typed_item_at_its_extremes_round_trips` (`cat020.rs`, bytes written out by hand).
- **OA-AST-117** A CAT020 record is refused, with its item, byte and reason, when the data source is missing, a spare bit
  is set, a value is short of its octets, an extension chain never ends (32 octets), a repetition factor is zero, a
  compound item is empty or names a subitem the category does not define, a character has no letter in the six-bit
  code, an explicit length is one or runs past the record, or the FSPEC is empty or ends in a zero octet. A bound is
  admitted at its edge and refused one past it: latitude 90 degrees, longitude 180 degrees, the 24-bit address, the
  12-bit track number and the 24-bit Cartesian coordinates at their extremes. An identification of six zero octets is
  kept raw, as in OA-AST-026.
  - **Tests.** `each_cat020_rule_is_broken_once`, `the_bounds_are_admitted_at_their_edge_and_refused_one_past` and
    `a_sensor_with_a_zero_identification_keeps_it_raw_and_a_test_target_says_so` (`cat020.rs`).
- **OA-AST-118** The items of a CAT020 record that a measurement does not read (the velocity I020/202, the vehicle
  fleet, the pre-programmed message, the contributing receivers, the Reserved Expansion and Special Purpose Fields and
  the others of the UAP) are skipped by their length from the UAP, kept as raw bytes in FRN order and written back as
  they came; none is refused for being unread.
  - **Tests.** `the_other_items_are_skipped_by_their_length_kept_raw_and_round_trip` (`cat020.rs`).
- **OA-AST-119** CAT019 (multilateration system status messages, Part 18, Ed 1.3) decodes and encodes the data source
  (I019/010), the message type (I019/000: 1 start of update cycle, 2 periodic status, 3 event-triggered status, others
  kept as sent), the time of day (I019/140) and the system status (I019/550: NOGO, OVL, TSV, TTF); the other items
  (I019/551, 552, 553, 600, 610, 620, the Reserved Expansion and Special Purpose Fields) are skipped by their length and
  come back as the bytes put in. NOGO is carried as sent, including its undefined value.
  - **Tests.** `a_hand_built_status_message_decodes_to_its_values_and_encodes_back`,
    `a_status_with_every_flag_and_a_longer_remote_sensor_list_round_trips` and
    `every_message_type_and_nogo_code_is_carried_as_sent` (`cat019.rs`).
- **OA-AST-120** A CAT019 record is refused when the message type is missing (the mandatory item with the source), an
  unused FRN (11, 12) is set, a time of day is short of its three octets, a repetition factor is zero, the remote sensor
  list runs past the record, a spare bit of I019/550 is set, a chain never ends, or an explicit length is one; the
  encoder refuses a time of day past 24 bits and a NOGO past two bits. Each is broken once.
  - **Tests.** `each_cat019_rule_is_broken_once` (`cat019.rs`).
- **OA-AST-121** The simulator writes a multilateration system (`oa_sensorsim::wam`, opt-in `--wam` of `oa-sensorsim`):
  CAT020 reports at the system's update period for each aircraft in its coverage, with the stated position error and
  detection rates, and CAT019 periodic status messages at the status period, in one stream in time order, the same
  bytes for the same seed. The CAT048 outputs and their pinned digests are untouched. An aircraft with no ICAO address is
  reported without one. A site value out of range is refused.
  - **Tests.** `every_covered_aircraft_is_reported_every_cycle_and_the_far_one_never`,
    `the_position_error_has_the_stated_sigma_and_the_detection_rate_the_stated_pd`,
    `the_stream_is_cat020_reports_and_cat019_status_in_time_order_and_decodes`,
    `a_system_over_empty_sky_still_sends_its_status_messages`,
    `the_same_seed_gives_the_same_bytes_and_another_seed_other_ones_and_the_digest_is_pinned` and
    `a_site_value_out_of_range_is_refused_and_an_aircraft_with_no_address_is_reported_without_one` (`wam.rs` of
    `oa-sensorsim`).
- **OA-AST-027** The Reserved Expansion Field and the Special Purpose Field of CAT021, CAT048 and CAT062 are
  kept as raw bytes and round-trip, and a length past the record is refused.
- **OA-AST-028** A CAT062 record written in a pre-standard layout (the Ed 0.17 UAP, the 100 datagrams of the
  sample `asterix.pcap`) is refused by the Ed 1.21 decoder and not misread; on the real file all 100 are
  refused and all 100 tile their blocks exactly under the Ed 0.17 layout with a constant data source and a
  time of track that never runs backwards.
- **OA-AST-078** Each field of the CAT021 quality indicators (I021/090: NICBARO, SIL, NACp in the first
  extension; SILS, SDA, GVA in the second; PIC in the third) is read from its own bits, so that a value
  in one field never shows in its neighbour, and an extension that is absent gives no value.
- **OA-AST-079** Each flag and field of the CAT021 target report descriptor extension (I021/040: GBS, SIM,
  TST, CL) is read from its own bits, an extension that is absent gives no value, and the primary subfield
  gives ATP, ARC, RC and RAB at their own bits.
- **OA-AST-080** A descriptor and a quality item with every extension present decode from the wire to
  the values worked out by hand from the bit layout and encode back to the same bytes.
- **OA-AST-081** Every unit constant (the LSBs of CAT021, CAT048 and CAT062 and the bit counts of the
  positions) has its exact value.
- **OA-AST-082** A refusal in a block header (short input, LEN below the header, LEN past the input,
  category not carried, no record) names its byte offset, counted from the start of the block plus the
  offset the caller gave for it.
- **OA-AST-083** A refusal in the FSPEC of a record that is not the first (empty, cut short, not the
  shortest, too long, a slot the category leaves unused, no data source identifier) names the record and
  the byte offset of the FSPEC octet or of the record.
- **OA-AST-084** A refusal inside an item of a record that is not the first (fixed, extended, repetitive,
  explicit-length and compound items, spare bits) names the record, the item, the subitem of a compound
  item, and the offset where the item or the offending octet starts.
- **OA-AST-085** A refusal by the typed layer in a record that is not the first (a value out of range, a
  compound primary subfield that is not the shortest, which is named before a failure of the same
  item) names the record, the item and the offset.
- **OA-AST-086** In a stream of blocks, a refusal in the second block reports the offset from the start
  of the whole stream.
- **OA-AST-087** In the aircraft derived data of a CAT062 record (I062/380) an unparsed subitem that
  repeats one the record already gives typed, or that stands for the address or the selected altitude, is
  refused as a duplicate; the same subitem number with no typed counterpart is written; subitem
  number zero is refused, and so is a record with no subitem.
- **OA-AST-088** A position count converts to 1e-7 degree rounded to nearest with ties away from zero,
  for both signs and for each width, and the conversion back rounds the same way.
  A raw count that is past 180 degrees (or a width beyond 32 bits) gives no position instead of a wrapped
  one.
- **OA-AST-089** A compound primary subfield is refused as not the shortest only when an all-zero octet
  ends it after the first octet, naming that octet; a single zero octet at the start is left to the empty
  compound refusal, and an item that is not compound is never refused.
- **OA-AST-090** A value is packed into an unsigned element of a given width exactly when it fits: the
  largest value of the width is accepted, the next is refused, and a 32-bit element takes every value.
- **OA-AST-100** (proof) `rd` and `take` never panic, overflow or read out of bounds for any start and
  length over inputs of up to 6 octets, and advance the position only on success by exactly the octets read;
  `sext` keeps the low bits and stays in range, for every value and width of 1 to 32 bits.
- **OA-AST-101** (proof) The FSPEC parser returns, for every input, either a non-empty list of FRNs with a
  position inside the input, or an error positioned inside the input, without panic or overflow. CAT048:
  every input (the FSPEC is read or refused within the 4 octets the UAP can address, so 5 octets cover all).
  CAT021 and CAT062: inputs of up to 3 octets.
- **OA-AST-102** (proof) Walking any item of the CAT048 UAP (every slot, SP and RE included) over
  any bytes of up to 24 octets never panics, overflows or reads out of bounds. A walk that succeeds
  ends after its start and inside the input; an error is positioned inside the input.
  - **CAT021 and CAT062 are not proved.** The same proof does not finish under Kani, at 24 octets
    or at 4, because the cost is the item recursion, not the input length. Their harnesses are kept
    and disabled. Their walks are covered by tests and by the `asterix` fuzz target, which shows no
    panic on the inputs fuzzed and proves nothing beyond them.
- **OA-AST-103** (proof) `parse_block` (the framing stage of `decode_block`) over any byte string of up to 3 octets, which holds the refusals
  of a short header, a LEN below three or past the input, no record and an unsupported category,
  never panics or overflows, and a block it accepts occupies more than zero and at most the input's octets.
  Whole blocks of 4 octets and more are beyond what the solver finishes (see `docs/VERIFICATION.md`).
- **OA-AST-104** (proof) Every six octets that decode as an identification encode back to the same six octets;
  a 24-bit time of day survives 1/128 s to milliseconds and back exactly, and neither conversion overflows for
  any `u32`.
- **OA-AST-105** A CAT062 position (I062/105) with a longitude beyond 180 degrees (2^25 counts) is refused by
  the decoder and by the encoder as an invalid value of that item, as a latitude beyond 90 degrees is; exactly
  +-180 degrees is accepted, and a raw longitude that would wrap in the unit conversion (0x40000000) is refused.
- **OA-AST-106** (proof) For every `i32`, the longitude check at 25 bits accepts exactly +-2^25 counts, and
  `raw_to_e7` at that width gives a position within 180 degrees or nothing, nothing only for a count the check
  refuses; neither panics.
- **OA-AST-107** A CAT021 high-resolution position (I021/131, LSB 180/2^30 degrees) with a longitude beyond
  180 degrees is refused by the decoder and by the encoder as an invalid value of that item; exactly +-180
  degrees is accepted. The three-octet I021/130 cannot hold a longitude beyond 180 degrees.
- **OA-AST-108** `uap_021(Cat021Edition::Ed24)` is Table 2 of CAT021 Ed 2.4 (section 5.3): 49 slots, the FRNs,
  items and lengths of the table, FRN 43 to 47 unused, 48 RE, 49 SP.
- **OA-AST-109** The Ed 2.4 and Ed 2.7 UAP tables are one table apart from the spare bits of I021/090
  (the codec is parameterised by the edition, not copied).
- **OA-AST-110** A record worked out by hand from the Ed 2.4 item definitions (I010, I040 with first extension,
  I131, I080, I073, I140, I090 with two extensions, I210, I145, I155, I160, I170, I020) decodes to the expected
  values and encodes to the same octets in Ed 2.4.
- **OA-AST-111** Ed 2.4 refuses, on encode and on decode, what only Ed 2.7 defines (MOPS version 3, a third
  extension of I021/040, a fourth of I021/090); Ed 2.7 accepts it.
- **OA-AST-112** Bit 4 of the third I021/090 extension is a spare bit in Ed 2.4 (refused when set) and SRC in
  Ed 2.7; bits 3/2 are spare in both.
- **OA-AST-113** The functions without an edition are Ed 2.7; records at the limits of I021/131 and I021/073
  round-trip in Ed 2.4.

## Historical speed and capacity harness (oa-perf)

- **OA-TRK-337** The standalone allocation checker ties every declared measured tracker/fusion
  route to its production source symbol and requires a positive route-specific runtime evidence
  field. Tracker fixtures include the default 4,096-track capacity followed by refusal and recovery,
  history wrap/replay and retention refusal, output/log overflow with fully preserved aligned row
  data and output reuse, and clock hold/forward/backstep with valid follow-up. Fusion seeds a
  confirmed geometry-matched key, fills one radar bucket past `MAX_BUCKET_PLOTS`, counts the
  deliberate overflow and unknown hard identities, and proves a later existing-key plot matches.
  Each armed window independently observes the injected-allocation control.
- **OA-TRK-338** A low-quality track is shown, marked, and never withheld (OA-TRK-343).
  - A track whose newest applied report carries `M_LOW_QUALITY` (OA-TRK-020) emits
    `O_LOW_QUALITY` (256) and `O_UNCERTAIN` on every row.
  - A report that passes the bar clears both, unless the radius rule of OA-TRK-343 keeps
    `O_UNCERTAIN`.
- **OA-TRK-339** The ADS-B adapter takes the per-axis velocity noise from a configurable table by
  NACv (`vel_sigma_mps`, 1-sigma m/s; entries 1 to 4 must be positive and not a number), whose
  default is calibrated against the measured error of the reported velocity on the 2026-11-14 ZAU
  clip (`NACV_VEL_SIGMA_MPS`); the NACv-bound table (`NACV_BOUND_VEL_SIGMA_MPS`, the bound over
  2.448) remains selectable. A velocity whose table entry is not positive is not used and is
  counted.
- **OA-TRK-340** The tracker gates a measurement's velocity against the filter's predicted
  velocity: if the smallest normalised squared velocity innovation over the two models exceeds
  `vel_gate_chi2` (default 13.8155, chi-square with 2 degrees of freedom at 99.9 %), or is not a
  number, the velocity is dropped for both models and the position of the same measurement is
  applied alone, counted in `velocity_gated`. A velocity the gate passes is applied unchanged, a
  late replay takes the same decision, and the counter is designed behaviour, not lost work, in
  capacity checks.
- **OA-TRK-341** The position gate can take a manoeuvre allowance (`gate_manoeuvre_mps2`, m/s^2,
  default 0 = none): the gate decision, and only it, adds an isotropic variance of
  `(0.5 a dt^2)^2` to the innovation covariance, `dt` the time since the track's last applied
  update; an accepted update is the same as without the allowance. A single forged report 2 km off
  a steady track is refused with any allowance in use at ordinary report intervals.
  - **Timing.** For a report that carries a velocity (an ADS-B report; a radar plot never does),
    the gate decision also adds `(sigma_t v)^2` to the along- and cross-track variance, `v` the
    track's speed and `sigma_t` 0.073 s, the timing noise of a direct ADS-B row measured on the real
    17 Nov 21Z hour and pinned in `docs/assurance/evidence/row-timing-adsblol-2026.11.17-2100Z.txt`.
    The term comes from logged fields only, so a replay decides as the live run did.
  - **Evidence.** On that hour, reports refused as jumps fell from 15,405 to 9,794 and filter
    restarts from 5,069 to 4,149; the median, 95th and 99th percentile position miss stayed at
    9.4, 89.3 and 357 m.
  - **Limits.** Rebroadcast and MLAT rows are noisier (0.19 to 0.40 s), so the term under-widens
    for them. An ADS-B report without a velocity gets no term.
  - **Velocity change.** For a report that carries a velocity, at a gap over 0 and at most 3 s
    (`ACCEL_MAX_GAP_S`) since the track's last applied update, whose velocity lies farther from the
    predicted velocity than 9.21 (`ACCEL_NIS_CHI2`, the 99 % point of two degrees of freedom) in
    normalised squared distance, through the report's own declared velocity covariance, and not
    farther than the velocity gate's, the step to that report is predicted again with the white
    acceleration density `a^2 dt` (m^2/s^3) added to every model, so the covariance the gate and
    the update use grows by what that velocity change implies. `a` is the straight model's
    velocity change over the gap divided by the gap, held to `ACCEL_CAP_MPS2`, 22.5 m/s^2. Source,
    14 CFR 25.337(b), eCFR as of 2026-12-03
    (https://www.ecfr.gov/api/versioner/v1/full/2026-12-03/title-14.xml?part=25&section=25.337):
    "The positive limit maneuvering load factor n for any speed up to Vn may not be less than
    2.1 + 24,000/(W + 10,000) except that n may not be less than 2.5 and need not be greater than
    3.8". The horizontal acceleration of a level coordinated turn at n = 2.5 is
    `g sqrt(n^2 - 1)` = 22.47 m/s^2. An aeroplane designed to a higher limit (up to 3.8, 36 m/s^2)
    can exceed the cap; a report then earns the cap and no more. The most a
    forged velocity can add is therefore a velocity variance of `(22.5 dt)^2` and a position
    variance of `22.5^2 dt^4 / 3` (116 m of standard deviation at 3 s), and nothing past 3 s or
    for a velocity the velocity gate drops. A report without a velocity, with one that is not
    finite, or whose velocity is as the filter expects adds nothing. A forged report 2 km off a
    steady track, with any velocity, is held at gaps of 1, 3, 10 and 40 s as without it (refused,
    or applied marked and rolled back; tested).
  - **Limit of the velocity change.** It does nothing for a report of unknown accuracy (no NACp or
    NACv; position sigma 378 m and velocity sigma 10 m/s per axis, the "never better than declared"
    rule), which cannot show a velocity change over its declared noise: 240 of the 9,819 reports
    refused as jumps on that hour (2.4 %, the kind of aircraft ae4d2d) are of that kind. The
    other 9,579 declare an accuracy (7,284 of 4.1 m, 1,526 of 12.3 m).
  - **Evidence of the velocity change.** On the 2026-11-17 21:00Z adsb.lol hour, reports refused as
    jumps fell from 9,819 to 6,627 and filter restarts from 4,164 to 2,149; the median, 95th and
    99th percentile position miss, to 2 m, went from 9, 87 and 379 m to 9, 85 and 367 m. On the
    five-minute excerpt the share of reports outside the innovation's 95 % radius stayed under 5 %
    in every bin (age under 2 s 0.0465 before and after). The filter's time per report did not
    change (1.95 microseconds per update before, 1.96 after, in one run). Capped at 10 m/s^2 instead: 7,372 and 2,478.
- **OA-TRK-342** The tracker can re-anchor on a run of rejected reports that agree with each other
  (`resync_consistent_k`, 0 = off, else 2 to 5): after that many consecutive rejected reports,
  each plausible after the previous rejected one by the speed rule (`oa_adsb::jump_verdict`), and
  the last also plausible after the track's last applied position, the filter restarts at the
  last (counted as a resync). A run of forged reports that the aircraft could not have flown to
  since its last applied report never re-anchors the track unmarked. The same holds for the
  `RESYNC_AFTER` (5) refusals in a row, which need not agree with each other: when the report that
  completes them is not plausible after the track's last applied position, a confirmed track with no move under way
  restarts there as an unconfirmed move (OA-TRK-347): counted in `resyncs` and in
  `moves_unconfirmed`, its rows carry `O_MOVE_UNCONFIRMED` and the old path is kept as its rollback
  point, until the track's next report decides it (OA-TRK-348), so a track that was truly lost
  recovers on the second report and a forged place is rolled back by the genuine ones.
- **OA-TRK-343** A confirmed track emits its row at every tick while it is alive, coasting or not: no row is
  withheld for its uncertainty. A row whose 95% horizontal uncertainty radius (the semi-major axis
  of the 95% ellipse of its position covariance, `r95_m_of`) is over `coast_max_r95_m` (926 m by
  default; infinity turns it off) carries `O_UNCERTAIN`, whether the track is coasting or live,
  and is counted in `rows_uncertain`. A coasting track keeps its coasting flag, so a consumer sees
  live, then coasting, then coasting and uncertain, and never an absent track.
- **OA-TRK-344** The first update row after a track was uncertain (an uncertain row was emitted
  since its last update row), after a gap of more than `reacquire_gap_ns` (15 s by default;
  `i64::MAX` turns the gap rule off) since its previous applied update, or after a re-anchor on a
  report, carries `O_REACQUIRED`; the following update rows do not.
- **OA-TRK-345** A row whose position covariance is not a number is never emitted: it is counted
  in `nan_covariance` as lost output, and, like a row not representable, in `rows_computed`, so
  that the rows computed equal the rows emitted, refused as not representable, refused for a
  covariance that is not a number, and lost to a full table. `rows_coast_withheld` is replaced by
  `rows_uncertain`, which is designed behaviour and not lost work in capacity checks. The
  uncertainty of a track coasting through a turn that began after its last report is known to be
  too small (the true error passes the radius); that limit is recorded by a test, not hidden.
- **OA-TRK-346** (supersedes the default values stated in OA-TRK-339, OA-TRK-340 and OA-TRK-341 by
  reference; their text stands as the history) The defaults are: velocity noise by NACv the
  steady-flight table (`NACV_VEL_SIGMA_MPS` = 0.6142, 0.5938, 0.5209, 0.7070 m/s for NACv 1 to
  4; the all-conditions table stays as `NACV_VEL_SIGMA_ALL_CONDITIONS_MPS`), velocity gate
  chi-square 400 (`VEL_GATE_CHI2`; the 13.8155 gate stays as `VEL_GATE_CHI2_STRICT`), position
  gate manoeuvre allowance 5 m/s^2 (`GATE_MANOEUVRE_MPS2`), consistent-run resync off
  (`resync_consistent_k` 0). Evidence: tuned on 2026-11-14 (position RMS 50.3 m with the table
  and gate 400 alone, 30.8 m with the allowance of 5, jump_rejected and resyncs cut by about
  85 %, a forged 2 km report accepted at a gap of 10 s instead of 12 s); the allowance of 5 was
  chosen on that day, before 2026-11-15 was examined. Validated on 2026-11-15 without
  re-tuning: position RMS 58.3 m (table and gate alone) against 32.0 m (allowance 5), jump_rejected
  22,624 against 3,257, resyncs 1,327 against 3; the variants with allowance 8 (31.3 m) and with
  the consistent-run resync (31.3 m) were not adopted, being chosen among on validation numbers.
- **OA-TRK-347** A large move of a confirmed track is applied at once and marked until it is
  decided.
  - **Move.** A move is a report that passes the position gate but lies more than
    `confirm_move_m` (926 m) from the predicted position. It is counted in `moves_unconfirmed`.
  - **Snapshot.** The track's measurement state before the move is kept in a pool of
    `confirm_pool` snapshots (64 by default, allocated once). If the pool is full, the move is
    applied and marked without one (`move_no_snapshot`). Such a move can be confirmed or left
    standing, but never rolled back.
  - **Mark.** Until the move is decided (OA-TRK-348), every row and forecast of the track carries
    `O_MOVE_UNCONFIRMED` (128). Its covariance is widened, so that its 95% radius is at least the
    distance to the old path's predicted position plus the old path's own 95% radius.
  - **Fail-closed radius.** If the widening cannot be computed, the row gets `FAIL_CLOSED_R95_M`
    (500 km) and is counted in `move_widen_failed`.
  - **Two covariances.** The forecast carries both:
    - the filter's own, used for association and the radar-disagreement test
      (`tracker_predict_checked`);
    - the widened one, used for output (`tracker_predict`).
    Reacquisition marking (OA-TRK-343) uses the filter's own radius.
  - **Late re-filter.** A late re-filter that moves a confirmed estimate by more than
    `confirm_move_m` starts a move the same way (`moves_late`, also in `moves_unconfirmed`). The
    row the replay emits is widened against the track as it was before the late report.
    `O_UNCERTAIN` is set if the radius exceeds the threshold.
  - **Scope.** Tentative tracks are not covered; the plausibility rule judges them. A move
    refreshes the drop timer like any update.
  - **Switch.** The rule is on by default; `confirm_moves = false` turns it off.
  - **Display.** Showing the flag on the display is not built.
  - **Verification.**
    - Kani proves two properties: `update_in_order` marks the row of a large move, and a row whose
      widening fails gets the fail-closed covariance.
    - Integration tests cover `update_in_order_held`, tick rows, forecasts, late-replay rows and
      the widened radius.
- **OA-TRK-348** The track's next applied report decides an unconfirmed move. A ground hold ends one whose
  window is over (OA-TRK-454), counted as undecided.
  - **Which reports decide.** Only a report that is applied, in a step that commits.
    - A report the gate or the update refuses decides nothing; `moves_decision_rejected` counts
      it.
    - A numerical refusal that undoes a step leaves the move, its snapshot and the pool as they
      were.
    - A report less than 0.5 s after the move decides nothing.
  - **Agreement.** Distances run from the report to two predictions: the moved track's, and the
    old path's (from the snapshot).
    - The limit is `confirm_agree_m` (300 m) plus ½·a·t², at most `confirm_move_m`. Here a is the
      gate's manoeuvre allowance and t the time since the move.
    - A distance that is not a number agrees with nothing.
  - **Outcomes inside the window** (at least 0.5 s after the move):
    - **Confirmed** (`moves_confirmed`): the report agrees with the moved track and is not nearer
      the old path. The flag clears and the snapshot returns to the pool. A tie, or a move with
      no snapshot, counts as agreeing with the moved track.
    - **Vote:** the report agrees with the old path only. A second vote rolls the move back
      (OA-TRK-352).
    - **Undecided** (`moves_undecided`): the report agrees with neither. The move stands and the
      flag clears.
  - **After the window.** The next report also leaves the move standing (`moves_undecided`).
  - **Window.** Four of the track's expected report intervals (else the configuration's), at least
    `confirm_window_ns` (5 s) and at most `drop_after_ns`.
  - **A move on a move.** If the deciding report is itself a large move, the earlier move counts
    as undecided. The new move gets its own window and keeps the original snapshot.
  - **Accounting.** Every move ends in exactly one counted outcome: confirmed, rolled back,
    undecided, or abandoned (`moves_abandoned_ended`, `_restarted`, `_resync`, `_demoted`).
    `moves_unconfirmed` equals the sum of the outcomes plus `tracker_moves_active`. The run report
    prints this check.
  - **Residual risk.** These outcomes are counted, but the tracker cannot refute them:
    - a second forged report that agrees with the moved track confirms the move;
    - a report that agrees with neither path, or comes after the window, leaves the move standing;
    - five consistent refused reports resynchronise the filter onto them (OA-TRK-352).
    Only a second source (radar or multilateration) can refute a sustained forgery.
  - **Verification.**
    - Kani proves the decision function `resolve_decide` for every configuration `check_config`
      accepts and every time and distance.
    - It also proves part of `update_in_order_held` for a report that is not applied; seeded
      tests check the rest (OA-TRK-354).
    - Integration tests check that an applied report of the real filter decides as stated.
- **OA-TRK-349** A rollback restores the snapshot, then applies the report.
  - **Restored:** filters, measurement history, times, counts, category and state. If the report
    is then not applied, the rollback is undone and the move stays.
  - **Kept:** the fusion columns (`disagree_until_ns`, `expected_ns`), the tracker's counters and
    its newest-update bound.
  - **Late re-filter during a move.** The rollback point is derived again from the ring: the track
    as it was before the move's report. Where the ring holds nothing from before that report (it
    began again at the end of a hold, OA-TRK-454, or the report is its oldest or has left it), the
    snapshot already held stays. If the report was refused in time order, the snapshot is
    released and `moves_rollback_lost_late` counts it. The mark stays, but the move can no longer
    be rolled back.
  - **Endings.** A replay that demotes, resynchronises or restarts the track ends the move
    (counted); a replay that is undone leaves it as it was. The track's end, restart or
    resynchronisation ends the move (counted).
  - **Refusals.** A report refused after a rollback was tried counts in the moved track's run of
    refusals.
  - **Verification (Kani).**
    - A rollback restores the scalar columns, the category, and the current filter's time and
      first state value. It keeps the fusion columns and the newest-update bound, and returns the
      snapshot to the pool.
    - `snap_take` then `snap_restore` puts back the current filter, the anchor filter and the
      ring, bit for bit.
- **OA-TRK-350** The rule changes nothing it does not mark.
  - A report within `confirm_move_m` gives outputs identical, bit for bit, to a tracker with the
    rule off.
  - A confirmed move leaves the following as they would be with the rule off: every row's
    position, time and flags; the covariance of every unmarked row; and every counter that is not
    the rule's own.
  - The exception is `rows_uncertain`, which can be higher, because a widened radius can cross the
    uncertainty threshold.
- **OA-TRK-351** Configuration and bounds of the move rule.
  - **Configuration.** `check_config` refuses a configuration unless all of these hold:
    - `confirm_move_m` is finite and positive;
    - `confirm_agree_m` is finite, positive and below `confirm_move_m`;
    - `confirm_window_ns` is over 0.5 s, at most one day, and not over `drop_after_ns`;
    - `confirm_pool` is at most 2^20.
  - **Counters.** The rule's counters are in the statistics and the run report.
  - **Memory.** 39 bytes per track, plus the pool and its free list (141 kB at the default). The
    tracker tables are 8.94 MiB at 4,096 tracks and 82.1 MiB at 38,000. A test checks the
    per-track figure.
  - **Pool size.** At most 7 moves were unconfirmed at once on each development day (2026-11-14
    and 2026-11-15). A forger who fills the pool removes rollback, never the mark.
  - **Rule off.** A report held back as a large move cannot occur with the rule off. If one does,
    it is refused and counted (`moves_internal_refused`).
- **OA-TRK-352** A rollback needs two reports on the old path, just as a confirmation needs two on
  the moved one.
  - **Two reports decide.** `CONFIRM_REPORTS` (2) reports at a place decide a move.
    - The move's own report counts for the moved place, so one further report confirms it.
    - The old path needs two reports of its own, at least 0.5 s apart.
    - So one stray or replayed report at the old place cannot undo a real relocation.
  - **Votes.**
    - The first report on the old path is a vote (`moves_old_path_votes`): it is applied as it is,
      and the move stays marked.
    - A second, at least 0.5 s later and inside the window, rolls the move back. One sooner waits.
    - A report that agrees with the moved track confirms the move and ends the count.
    - A report the gate refused counts as a vote as an applied one would, including one in a run
      of refusals.
  - **Resynchronisation.** Five refused reports in a row resynchronise the filter onto them,
    which ends the move (`moves_abandoned_resync`).
    - The rows after it carry `O_MOVE_UNCONFIRMED` and `O_UNCERTAIN` until the move's window would
      have ended (`moves_resync_marked`).
    - The mark is judged per row, so a silent track stays marked until its next report or its
      drop.
    - A new move ends this mark and starts its own.
  - **Late replay.** A late replay that releases the snapshot clears the vote.
  - **Verification.** Kani: `resolve_decide` (OA-TRK-348).
- **OA-TRK-353** Sometimes a snapshot exists but the old path cannot be predicted at the report's
  time. Then the report agrees with nothing.
  - **During the window.** The report is applied and counted in `moves_old_path_unpredictable`
    (applied reports only). The move stays marked; a report that agrees with the moved track does
    not confirm it.
  - **After the window.** The next applied report leaves the move undecided.
  - **No snapshot** (the pool was full). The old path is unknown, not unpredictable, and the moved
    track decides as in OA-TRK-348.
- **OA-TRK-354** A report that is not applied changes nothing but its counters.
  - **What stays.** The track, its move columns and its snapshot are unchanged, with these
    exceptions:
    - the current filter's run of refusals;
    - `jump_rejected`, which rises by one;
    - at most one of `moves_decision_rejected` and `moves_old_path_votes`, which rises by one.
  - **Nothing else.** No row is emitted and no outcome is recorded.
  - **Snapshot.** The snapshot taken from the update's own transaction capture equals the track's
    state in every field. One unit test (with a wrapped ring) and four Kani proofs check this.
  - **Proved** (Kani, `large-move-decision-rejected`). The move's own columns, the old-path vote
    time and the counters change only as stated. The move's start time, the vote time, the report's
    time and flags and the distances are symbolic, and every other column is at one fixed value.
    `decide`, `filter_apply` and `filter_miss_m` are stubs, and the configuration is the default.
  - **Tested, not proved.** The pool snapshot and the track's other columns are unchanged, over
    24,000 seeded cases through the real `update_in_order_held`
    (`a_report_that_is_not_applied_leaves_the_whole_pool_snapshot_and_the_track_unchanged`). The
    test compares every snapshot field, and a field added to the snapshot later does not compile
    until the test names it.
  - **Not proved** (integration tests only): an applied report, a report that is itself a large
    move, ticks, forecasts and the late replay.
- **OA-TRK-355** The vertical filter cross-checks a reported barometric vertical rate against
  accepted raw barometric altitude history when the earlier altitude is more than 0 s and at
  most 10 s older. A rate above four unknown-state prior standard deviations (7,200 ft/min) is not used to
  initialize velocity until its integrated displacement both exceeds the quantization uncertainty
  and agrees with the independent altitude delta. An insufficient high-rate sample does not move
  the raw-altitude anchor, so dense samples can accumulate evidence. A clearly contradictory rate
  is omitted while an accepted altitude still updates the filter. The raw history advances only on
  accepted, strictly later barometric altitudes; repeated altitude-gate rejection resynchronizes
  from the raw altitude-derived rate only when its displacement exceeds the same uncertainty
  bound. Coverage: tracker-entry tests for stable altitude under -15,000 ft/min, corroborated
  rapid descent, and a contradictory rate during an established descent; Kani rollback field
  comparisons include the raw history.

## Historical release replay comparison (oa-track canonical output)

## Historical COMPASS export (oa-compass)

A tool crate (not in the workspace yet; class `split` when it is built) that writes one recorded UTC day of OpenATCA tracker output
and of ERAM tracks as raw ASTERIX CAT062 Ed 1.21 for OpenATS COMPASS. The conversion of a row to the values of
a record is core (`src/core`); the encoder glue, the files and the binary are shell. CAT021 export is not in
scope.

## Independent track-set accuracy scoring

- **OA-TRK-401** Velocity lag. A measurement carries `vel_lag_s`, how far its velocity lags behind the
  aircraft's.
  - It is zero unless the source sets it. ADS-B sets `VEL_LAG_S`, 1.0 s. A lag outside 0 to 10 s, or not a
    number, refuses the velocity as bad.
  - The horizontal filter treats the velocity as the aircraft's velocity `L = vel_lag_s` seconds before the
    report. Against the state, the expected measurement is `z = R(-w L) v`: the state's velocity turned back
    by its turn rate `w` over `L`. The update is linearised at the state, so a lagged velocity also
    corrects the turn rate, and the turn-rate column of the Jacobian is the derivative of `z`.
  - The velocity gate compares the report against the same expectation, with the same innovation
    covariance as the update.
  - At a lag of zero the update and the gate are the plain velocity ones, bit for bit. The straight model's
    turn rate is zero, so its update is always the plain one.
  - A report that agrees with the expectation leaves the state unchanged. The covariance stays symmetric
    and not negative. A singular innovation covariance changes nothing.
  - Limit: with the ADS-B lag, the shipped gate accepts a report forged 2 km away after a 9 s gap in the
    track's reports, against 10 s without the lag.

## Interface versioned conformance inventory
- **OA-IFACE-001** The machine-readable `validation/interface-conformance-v1.json` records public source
  versions for NAM/ERAM non-U.S. ACC session requirements, TFMDI XML 1.7, and ASTERIX CAT021/048/062.
  Synthetic ASTERIX and NAM vectors accept selected declared examples and refuse listed edition, framing,
  repetition, coordinate and profile defects. Generic XML tests establish only well-formed XML parsing and
  explicit security refusals; ASDI XML payload/XSD semantics and TFMDI file profiles are not implemented, and
  the SWIM TFMData decoder is not treated as a TFMDI decoder. Explicit CAT021, CAT048 and CAT062 edition
  tables mark the tested profiles and partial typed-field coverage. For every current interface, the registry
  distinguishes implemented session or parser scope from unsupported wire fields/extensions; it does not claim
  whole-ICD conformance, operational interoperability, or parity with unavailable legacy traffic.

## Sealed hold-out guard (oa-sealed, tools/sealed_guard.py)

The hold-out data used to score the system is sealed: no development tool may read it. These
requirements protect the integrity of scoring, not an operational function.

- **OA-SEAL-001** The sealed data is listed once, in `crates/oa-sealed/sealed_paths.txt`, under
  the data root `$OPENATCA_DATA`: the `seal` entries, the days of OA-SEAL-010 and the windows of
  OA-SEAL-011.
  - The Rust guard compiles the list in and never reads the file at run time, so a binary carries
    the list it was built with. Sealing a new entry needs every binary that reads data rebuilt. A
    test checks that the compiled-in list equals the file byte for byte. The Python guard reads
    the file.
  - Both parse it to the same set.
  - A list that does not parse refuses every path.
  - **Data root.** The data root comes only from `OPENATCA_DATA`, and no binary carries a default
    or any path of the machine that built it. With it unset, both guards refuse every path with
    `refused by OA-SEAL-001: the data root is not set, so nothing is read; set OPENATCA_DATA to the
    absolute path of the data directory`, and warn so once at start. An empty or relative value, a
    root that is not a directory, and a missing or wrong sentinel are refused as before.
- **OA-SEAL-002** A path is resolved before it is checked: relative parts, `..`, every link, a
  linked parent, and for a path not yet created, its nearest existing ancestor. It is refused, with
  a message naming the rule, in any of these cases:
  - it is, lies inside, resolves into, or names a sealed entry;
  - it is a directory that holds a sealed entry;
  - a link on it cannot be resolved;
  - when opened, the file has more than one hard link (a second name defeats the name check). So
    data from `cp -al`, `rsync --link-dest` or dedup trees must be copied before it is read;
  - its metadata cannot be read.

  Keeping sealed rows out of a mixed file is a content rule (OA-SEAL-014), not a path rule.
- **OA-SEAL-003** A tool that walks a directory checks every file it opens through the guard's
  opener, not only its arguments.
- **OA-SEAL-004** Nothing switches the guard off. It reads no environment variable, flag or file,
  and an unknown option of the checker is a usage error.
- **OA-SEAL-005** Command-line readers refuse sealed paths.
  - `oa-replay` exits nonzero with an error naming `OA-SEAL-001` for an input or listed entry that
    resolves into sealed data (`crates/oa-replay/tests/sealed.rs`).
  - `oa-flight` (in `oa-flight-sfdps`) refuses a sealed recording directory with exit 2
    (`crates/oa-flight-sfdps/tests/cli.rs`).
- **OA-SEAL-006** Every file access in the workspace goes through the guard or carries a stated
  reason. `crates/oa-sealed/tests/targets.rs` enforces this.
  - **Targets.** Every bin and example target uses the guard or is listed with a reason in
    `crates/oa-sealed/exempt_targets.txt`. The test fails on any of these: an unlisted target that
    does not use the guard, a listed target that does not exist, or a listed target that uses the
    guard.
  - **Bare calls.** In `src/` and `examples/` of every crate, the following fail the test unless a
    `// seal-allow: <why>` comment covers the line:
    - `File::open`, `File::open_buffered`, `File::options` and `OpenOptions`;
    - `fs::read`, `read_to_string`, `read_dir`, `metadata`, `symlink_metadata`, `copy` and
      `hard_link`;
    - `Command::new`.
  - **What counts as a use.** Each of these is caught:
    - generic and turbofish spellings, and a function passed as a value;
    - the `.read_dir()` method;
    - aliases through `use` trees or `type`;
    - a `pub use` of `std::fs` or `std::process`;
    - an `include_bytes!` or `include_str!` whose argument is not a string literal.
  - **The scanner.** It lexes strings, characters, lifetimes and nested comments.
    - Only `#[cfg(test)] mod` modules are skipped.
    - A stale allow fails the test.
    - The number of allows is pinned exactly (`ALLOW_COUNT`, 111).
  - **Tests, benches and `build.rs`.** These are scanned the same way when the file names the data
    root: a string holding `OPENATCA_` or `openatca-data`. A test module that names it is scanned
    too.
  - **Dependencies.** A manifest that adds `libc`, `memmap`, `memmap2` or `walkdir` needs a
    `# seal-note: <why>` comment.
  - **Exceptions, with reasons:**
    - oa-arinc424 has no dependencies, so it cannot use oa-sealed;
    - oa-geo is a core crate and cannot depend on a shell crate. The bare calls of these two crates
      are in tests only, and their count per file is pinned;
    - oa-trace reads only the repository's own sources.
  - **Not covered:** a `#[cfg(test)] mod` declared in a source file is never scanned, and `#[path]`
    attributes are not read.
- **OA-SEAL-007** The guard checks the path, opens the file, then checks the opened descriptor's
  resolved path where available.
  - A link swapped in between the check and the open is refused.
  - A file with a second hard link is refused when it is opened.
  - Tests: `crates/oa-sealed/tests/guard.rs`. `oa-replay::list_recordings` checks the directory and
    each entry before using it (`crates/oa-replay/tests/sealed.rs`).
- **OA-SEAL-008** The list is printable ASCII and newlines only. Each line is a word, one space and
  a value. Both parsers refuse anything else, and refuse the same inputs.
- **OA-SEAL-009** Of the four-day recording `scds/rec-20261119`:
  - **Sealed:** the name prefixes `day2*`, `day3*` and `day4*` (hold-out days A to C, including
    renamed or partial copies) and `runs*` (the run log covers every day).
  - **Open:** `day1` (the tuning day) and `bin`.
  - **Refused:** the recording folder itself, as a holding directory, and any path that keeps the
    components `scds/rec-20261119/day2` (or day3, day4, runs).
  - **Not caught by any path rule:** a copy renamed outside those components.
  - **Tests:** `crates/oa-sealed/tests/guard.rs` and `tools/test_sealed_guard.py`.
- **OA-SEAL-010** The days 2026-11-20 to 2026-11-22 are sealed under the directories `raw`, `scds`
  and `derived`.
  - **Exempt:** `raw/rap` and `raw/awc`, which hold weather inputs, not scored data.
  - **Name matching.** Each path component is normalised by deleting `.`, `-` and `_`. The compact
    day (`20261120`) is then matched as a substring, at any depth. A day split into components
    (`2026/11/20`) also matches.
  - **Scope.** A directory named `raw`, `scds` or `derived` anywhere in a path is a scope, so a
    copy under another root is refused. Ordinary files under such a directory can be refused, and
    that is accepted: the rule fails closed.
  - **Also sealed:** `scds/stdds-20261119-holdout*` and `scds/stdds-smoke-20261119*`.
  - **Not matched:** day-first dates, month names, non-ASCII digits, and anything outside the
    scopes. A copy so named is caught only by the window rule (OA-SEAL-011, 014).
  - **Accepted near misses** (tested): other days, the exempt weather paths and
    `scds/rec-20261119/day1`.
  - **Tests:** Rust and Python, including parser parity on malformed `day`, `dayscope` and
    `dayexempt` lines.
- **OA-SEAL-011** Any row or frame timed inside a sealed window is sealed, whichever file holds
  it.
  - **Format.** The list holds `window <from> <to>` lines, in UTC and half-open. Both parsers
    read them to the same set and refuse a malformed or empty window.
  - **The window.** The list has `window 2026-11-20T00:00:00Z 2026-11-23T00:17:00Z`.
  - **Margin.** Every window is widened by 15 minutes on each side when read (`WINDOW_MARGIN_NS`).
    The margin covers rounding, parser differences and feed lag; the SFDPS lag floor is 58 s.
  - **Interfaces.** `oa_sealed::in_sealed_window` and `sealed_windows()`; in Python,
    `sealed_guard.in_sealed_window` and `Guard.windows`.
  - **Several windows** are read as one span, from the earliest start to the latest end.
  - **No window line.** Every instant is sealed, and tools print
    `seal list has no window: every timed row is dropped`.
  - **A list that does not parse.** Tools print
    `seal list does not parse: every timed row is dropped and every sealed path refused`.
- **OA-SEAL-012** Directory walks use `oa_sealed::walk_unsealed` (Python: `Guard.walk_unsealed`).
  - A refused entry is skipped and counted, never opened.
  - A sealed walk root is an error.
  - Each canonical directory is visited once. Entries are sorted bytewise, and a repeat or a link
    back is counted as `already_visited`.
  - Nesting deeper than 64, and a missing root, are errors.
  - `oa_sealed::read`, `read_to_string` and `fuzz/make_corpora.py` read through the guard.
  - Tests in Rust and Python cover self-links, sibling links, deep trees, a missing root and the
    sort order.
- **OA-SEAL-013** Library functions that open a path read through the guard:
  `oa_zip::read_archive_file`, `oa_nasr::open`, `oa_dof::read_file` and `oa_tiff::read_file`. A
  sealed path gives an I/O error that names OA-SEAL-001.
- **OA-SEAL-014** Every reader of timed data drops rows and frames in the sealed window before it
  admits them, and counts what it drops.
  - **`oa-replay`.** It drops a whole decoded document when a message time is in the window, and a
    whole ADS-B frame when any row time is in it. Dropped data appears in no other count.
    Tests: `crates/oa-replay/tests/seal_window.rs`, `tfms_fns.rs`, `fixm_sealed_policy.rs` and
    `notam_sealed_policy.rs`.
  - **Other readers.** Each has a drop-and-count test:
    - `oa-flight-sfdps` (`tests/sfdps.rs`);
    - `oa-feed` (`tests/stdin.rs`);
    - the `oa-truth` clip reader (`src/shell/clip.rs`);
    - the `oa-scope-replay` clip reader (`tests/replay.rs`);
    - the `oa-adsb` archive reader (`tests/archive.rs`).
- **OA-SEAL-015** `oa-adsb-clip` never replaces a file and never clips sealed data.
  - **Creation.** It creates the `.source` sidecar, then the clip, each with `create_new`
    (`O_EXCL`). An existing output is refused. On failure it removes only the files this run
    created.
  - **Sealed rows.** A report timed in a sealed window refuses the whole clip: exit 2, nothing
    written, and `sealed-window rows dropped: N` printed.
  - **The sidecar** records each input path with its SHA-256, the time window and the counts.
    There is no sidecar for `--out -`.
  - **Tests.** One test inserts the clip name between the check and the create. Another checks
    the cleanup after a write failure.

## Real radar data (oa-ppb)

The STARS plot/playback files of public NTSB dockets are read by `tools/oa-ppb` (format in
`docs/PPB_FORMAT.md`). The files are never part of the repository.

- **OA-PPB-001** A line is a sensor target report (a plot) when its column 15 is `R`, a STARS
  track record when column 15 is a track number and column 16 a track status, and neither
  otherwise. A line with fewer than 53 tab-separated fields, or whose time cannot be read, is
  unreadable and counted under its own reason.
- **OA-PPB-002** Every plot line of a sensor in the header is used or counted under exactly one
  reason: no range, range outside 0.3 to 324 NM, no azimuth, azimuth over 4095, a sensor not in the
  header. The counts of lines, readable lines, plots used and every reason add up.
- **OA-PPB-003** A Mode 3/A code is offered to the tracker only when its flag is `V` and it is four
  octal digits; it is packed to the 12-bit value the tracker takes. A code with another flag, or
  with a digit 8 or 9, is not offered and is counted. Mode C is offered (in feet) only with flag `V`.
- **OA-PPB-004** A plot of a sensor named as ADS-B is never offered to the tracker as a radar plot:
  it becomes an ADS-B report with its aircraft address, position, altitude and code. One without an
  address, or without a position, is counted and dropped.
- **OA-PPB-005** The header gives the sensors and their plane offsets in nautical miles and the
  reference point; a header without the data marker, a reference point or a sensor is refused, and a
  line longer than 65,536 bytes is refused.
- **OA-PPB-006** A plot becomes the tracker's plot with range in metres (1,852 per nautical mile),
  azimuth as ACP counts over 4,096 turns in degrees clockwise from north, and the registration
  offsets added when asked; a time inside a sealed window is dropped and counted.
- **OA-PPB-007** The scan period of a radar is fitted from its plots' times and azimuths (a plot is
  a beam crossing, so time minus azimuth over 360 times the period is the same at every scan),
  and the epoch is a north crossing of that fit.
- **OA-PPB-008** A fused track is joined to an ADS-B aircraft by position and code together, never
  by code alone. At a scoring time (every 6 s) the track's state is its latest row at most 5 s old,
  moved on by its velocity, and the aircraft is interpolated between two ADS-B reports at most 10 s
  apart (none before the first or after the last). A track claims the nearest aircraft within
  2,778 m, within 1,000 ft when both have an altitude, and whose Mode 3/A code does not differ when
  both have one (a codeless track claims no coded aircraft); the nearest claimant is the primary track and the others are duplicates. An identity swap is a change of claimed aircraft between two strong runs of one track: at least two consecutive scoring steps of one aircraft, at least half of them backed by the track's newest plot (at most 13 s old and within 2,778 m of the aircraft, or the track keyed by the aircraft's own address). It is stamped with the end of the first run and the start of the second and reported by that gap, 12 s or less and longer, beside the loose count of any change between runs of two steps. An aircraft is scored only
  while a radar plot lies within that gate and it moves at 25 m/s or more over 20 s, so a parked or
  taxiing aircraft is not a missed track.
- **OA-PPB-009** The measurement run uses the network fusion with registration off, the plots of
  every radar (not the ADS-B sensor) in time order a second at a time, and the ADS-B reports only
  when asked. It scores position error (median, 95th and 99th percentile, per radar by the plot a
  row's newest measurement came from), gaps over 36 s between tracked times of one unbroken stretch of
  scoring times (a hole in the ADS-B reports, time on the ground or out of sight of the radars ends
  a stretch), duplicates, swaps, tracks with no aircraft or
  STARS track point, radar-only traffic from the STARS track points and the rows carrying the
  radars-split and code-conflict flags. The report quotes no row of the file.
- **OA-PPB-010** The falsely confirmed tracks near a true track of EUROCONTROL-SPEC-0147 Ed 1.3
  (R20, 4.2.16) are counted twice, with at least 3 reports, within 9 NM and within 7 NM of a truth
  point, away from any, and with fewer reports. The first count uses the library scorer's truth,
  the radar-visible moving ADS-B aircraft, and equals the library's own count. The second adds the
  ADS-B aircraft a radar sees that are slow and the STARS Established track points (the nearest point
  of each STARS track within 3 s of the scoring time, with its Mode 3/A code and Mode C): a track
  within 1,852 m and 500 ft of a point claims it unless both codes are present and differ. STARS
  aircraft with more than one of our tracks at once are reported as duplicates. Track records that
  are not Established are kept apart and only flag how many of the near tracks lie within 4 km of
  one at half their scoring times; they are never truth.
- **OA-PPB-011** The scorecard prints, for each capture of a list kept locally (name, file and ADS-B
  sensor names on a line, tab separated), the position median and 95th percentile, the update
  probability for the 5 NM (6 s) and 3 NM (5 s) services (the share of flights meeting the limit and the lowest flight of each), the strong swaps by gap,
  the aircraft with a duplicate, the aircraft never tracked, the gaps over the gap limit, R20 per
  hour against the ADS-B truth, against ADS-B plus STARS, and read literally (duplicates counted as
  false, tracks without a code left out), and the wandering keys, those with at least 5 jumps
  between consecutive reports of over 500 m/s implied speed and over 1,500 m apart within 12 s. A second command sets two
  cards side by side with the change of each figure. The card ends with the number of tracks that carried the two-aircraft
  flag. `card-session` prints the same card from the fusion the regional session builds (OA-REG-098): the session's sensor
  profile in place of each site's fitted errors and the session's fusion settings, over the same plots a second at a time.
  The card quotes no row of the file.
- **OA-PPB-012** The incident replay (`ppb-run incident`) gives the fused tracks of a recording to the
  session's conflict alert, which is the configuration the session builds for its offline scale profile
  (look-ahead 120 s, hold 120 s, its budgets and limits). The alerts the report counts as open, and the episodes it lists, are those the scope shows (OA-CA-076: in conflict or ended under 3 s ago); an alert that leaves the scope and returns inside the hold is a new episode from the cycle it returns, as one that returned after the old 3 s hold was, and the time of the first alert is not changed by it with the one volume's minima set to the terminal
  minima of `docs/M5_DESIGN.md` (3 NM and 1,000 ft: JO 7110.65 sections 5-5-4 and 4-5-1, to be checked against
  the current edition) unless the command line sets others; the session's own development volume is not a
  minimum. It does so once a second with the rows stamped at that second and flagged as ticks, as the session
  does at a cutoff, once with the ADS-B reports withheld from the fusion and once with them. The event is the
  closest approach of two moving aircraft in the recording's own reports (the larger of horizontal distance over
  the horizontal minimum and vertical distance over the vertical minimum, at the times of the reports, aircraft
  moving at 25 m/s or more), or a time given on the command line; a flight that STARS names by flight
  identification on records with no aircraft address is an aircraft of those reports through its track
  points. A track holds an aircraft when it is the nearest track within 1 NM (and 1,000 ft where both
  altitudes are known) of the aircraft's position, one track to one aircraft. The report gives, for the pair
  (or the one aircraft): the seconds both were held, whether each was held at the event second, each alert
  episode on the pair with its start and end against the event, the predicted time to loss at its first
  cycle, and the first with no coasting or uncertain track in it; and for every other pair within the window
  around the event, the count of episodes, of pairs, of those open at the event second and of those started in
  each minute, beside the same counts without a coasting or uncertain track in the episode. For the event pair
  it gives at the start of each episode the horizontal and vertical separation of the two tracks, their
  altitudes, and whether the vertical part of the test was used or skipped (an altitude or a vertical rate
  unknown on a track makes the test horizontal only). Given the event's position it also gives, for the ten
  minutes before the event, the episodes and distinct pairs of other pairs open in each minute within 10 NM of
  it (by the episode's midpoint at its most urgent cycle), with and without a coasting or uncertain track. It also gives the
  conflict alert's shortfall counts, which a count is read with. The report quotes no row of the file and
  names no person; the dockets' own pages give no event time, so the time and the pair are the recording's.
  HOLE: the replay gives no altitude age, so the vertical bound is not exercised (the tracks carry `ALT_AGE_UNKNOWN_DS`, which tests an unknown-rate pair horizontally only, as before OA-CA-064).
- **OA-PPB-013** The incident replay also runs the session's terrain warning (MSAW) on the same rows, when the
  command line gives an input manifest of the session's own format (`--msaw`: the configuration, the terrain
  tile directory, the obstacle files and optionally the chart, each named beside the manifest). It gives the
  service the rows of each second sorted by address, as the session does at a cutoff, built from the fused row
  the way the conflict alert's are (position, velocity, radius, the altitude and rate only where the row has
  them, the coast, uncertain and unconfirmed-identity flags, the ground state unknown, the altitude age,
  taken as the seconds since its variance last failed to grow, which stands for the time of the last barometric report
  that a fused row does not carry, through the one service and the configuration the session builds, so that a recording holds no
  altimeter setting and the service lowers the altitude by its allowance and counts the row. The vertical rate
  is the one the session gives (OA-MSAW-018): the tracker's less two standard deviations and flagged unknown
  above 5 ft/s, and, in the run that includes the ADS-B reports, the worse of that and the descent of the
  aircraft's own reports, from the change of their altitude since the recording carries no rate. A manifest that
  does not load, or a service that does not evaluate a cycle, is an error or a counted failure, never a silent
  skip. The report gives, beside the conflict alert's, the cycles, the failures, the terrain tiles and chart
  sectors loaded, the service's counts of rows, rows evaluated, rows without an altitude, without an altimeter
  setting, with an unknown rate, over budget, without terrain coverage, below the chart and not alerted, bad
  and over capacity; the episodes, of them those that reached a warning, the tracks alerted and warned; and per
  UTC hour the episodes, those with a warning and the tracks warned. For the event aircraft it gives the
  episodes of the tracks holding it, whether any reached a warning, and the first caution and first warning in
  seconds before or after the event and before the end of the replayed tracks. The report quotes no row of the
  file; a terrain tile, an obstacle file or a chart of the manifest belongs to the person running it and is not
  kept in the repository.

## Best-in-class scorecard (tools/gen_scorecard.py)

- **OA-MEAS-001** `docs/scorecard/SCORECARD.md` is generated by `tools/gen_scorecard.py` from
  `docs/scorecard/bars.toml` and the evidence files named in `docs/scorecard/evidence.toml`, and holds one
  row per metric.
  - **Row.** The metric and its unit, our measured value, the three bars of `docs/BENCHMARKS.md` (floor,
    legacy, best published) and a verdict, with beside it our value's data window, code version and
    evidence path, and for each known bar its document, section, page, source grade and basis (common-time,
    per-report, standard limit, published study or design target, with the data window).
  - **Verdict.** `below` when ours is worse than a numeric floor, `beats` when floor, legacy and best
    published are all numeric and ours is strictly better than all three, `meets` otherwise when ours is no
    worse than the floor, and `unknown` with its reason when there is no evidence or no numeric floor.
    Which direction is better is set per metric.
  - **Nothing blank.** A metric with no evidence says so and gives the next step. A bar that is not known
    is `unknown` with why and the next step, and is listed with both.
  - **Evidence.** Our value is read only from text output that a tool or a CI job already produces (the
    ESASSP block of the track scorecard, the response-limit and memory-limit job summaries, the nuisance
    table of `measure.yml`), through a named extractor. A missing line, a missing occurrence, a command not
    seen in the pixels or a unit that differs from the metric's is an error, not a zero. A file with several cards is read
    at the card named by `section`. A line the card marks as not measured is shown as not measured, with the
    next step, and gives no value.
    Evidence from simulated scenes (`synthetic = true`) puts "synthetic" in the verdict itself. Evidence is public
    or synthetic data only.
  - **No figure is invented.** Every bar number is one of `docs/BENCHMARKS.md`, with the source named
    there; where that page gives a dash or only a method the bar is `unknown`.
- **OA-MEAS-002** `python3 tools/gen_scorecard.py --check` fails unless `bars.toml` parses; every metric
  has a floor, a legacy and a best published bar that is a value or text with a source (document, section,
  page, grade, where it was read) and a basis, or an `unknown` with why and a next step; every table row
  under sections 3.1 to 3.4 of `docs/BENCHMARKS.md` is claimed by a metric, and no metric claims a row that
  is not there; each evidence entry names a metric, a known extractor, a readable file, a window and a code
  version; and `SCORECARD.md` is the text the generator writes. It runs in the `check` job of `ci.yml`.

- **OA-MEAS-003** The `coverage` input of `.github/workflows/measure.yml`, set to `true`, measures structural coverage of the
  workspace tests on GitHub (SOFTWARE_VERIFICATION_PLAN.md section 4, PSAA.md 7.4), never on a laptop, in two legs
  of one source. The stable leg builds the tests of every workspace package with the compiler's own
  `-C instrument-coverage`, runs them, merges the raw profiles with `llvm-profdata` and reads them with `llvm-cov`,
  both from the `llvm-tools` component of the same toolchain; its figures are lines, functions and regions. The
  nightly leg does the same on the pinned nightly with `-Z coverage-options=branch` for the branch figures, and its
  results are to be confirmed on the stable build. `.github/scripts/coverage_report.py` (standard library only)
  turns each export into a table per crate, safety crates first (oa-track, oa-track-core, oa-ca, oa-msaw,
  oa-net-state, the display core, oa-sha256, oa-sha256-ni), with the lines no test ran, and per file, and lists the 20
  safety files of lowest line coverage (of at least 10 lines) and the 20 with the most lines not run. Counted are the files of `crates/` and `tools/` except test,
  example and bench files and build scripts; test code written inline in a source file counts in that file, because
  the export cannot separate it, and doctests are not measured. Files that a
  `#[cfg(test)] mod name;` declaration mounts are test code and are left out of the figures. The export and the tables
  are the artifact, and no percentage is a threshold.
  A profile that cannot be read (of a program a test killed) is named and left out, which can only show less coverage.
  The input set to `check`, and the `coverage-check` job of `after-land.yml` on every landing, run only the tests of
  the reviewed safety crates on the pinned nightly, and
  `.github/scripts/coverage_analysis.py` reads their line and branch listing and checks it against
  `docs/verification/coverage/<crate>.md` (index and totals in `COVERAGE_ANALYSIS.md`), which have a row, with its
  class and reason, for each region that no test runs in the safety crates of its list `REVIEWED`. That
  job fails on a region of those crates without a row, a badly formed row, a reason that cites nothing where its class
  needs a file and line, and a row not yet reviewed. The other safety crates, and the files in its list
  `OPEN_FILES`, are open: the check prints how many regions each has.
  - **Tests.** `.github/scripts/test_coverage_report.py` (the files counted, the crate of a file, the percentage
    rounding, the safety order and sums, the ranking, the executables read from the build, the files a `cfg(test)`
    module mounts) and `.github/scripts/test_coverage_analysis.py` (the regions, their keys, the check and generate).

- **OA-MEAS-004** `docs/capacity/CAPACITY.md` is generated by `tools/gen_capacity.py` from
  `docs/capacity/figures.toml`: the published capacity figures of ERAM and STARS (tracks, radars, flight plans,
  displays, positions and the like) beside ours. `python3 tools/gen_capacity.py --check` fails unless every
  published figure has a positive value and a source (document, where in it, date, and a quote of at most 15
  words) or is `not_found` with why and the next step; every `ours` entry names a CI run (a numeric run id), the
  40-digit commit, the data window, the kind (synthetic, recorded or test), an evidence file that names the run and
  holds the cited line, and an expression whose one group gives the number in the figure's unit (our value is read
  from the evidence, never typed); a figure we do not meet, have not measured or measured only in part carries a
  hole with why, the next step and `revisit = true`; and `CAPACITY.md` is the text the generator writes. A synthetic
  measurement says so in its verdict. It runs in the `check` job of `ci.yml`. The `scale-memory` job of
  `measure.yml` prints the live-track count of its 10,000-aircraft load for this table. Evidence is public or
  synthetic data only.

- **OA-MEAS-005** Disaster floor (row w5-12): one surviving node with a single core and 64 MB of memory carries
  10,000 aircraft of the synthetic CONUS load with tracking, conflict alert and terrain warning on, in real time
  and with nothing lost. The step "Disaster floor" of the `memory-limit` job in `after-land.yml` (every push to
  main and nightly) runs `regional-scale-load --variant conus --aircraft 10000 --seconds 90 --msaw` held to one
  core (`taskset -c 0`) and to 64 MB of resident memory with no swap (a cgroup v2 scope with `MemoryMax=64M` and
  `MemorySwapMax=0`), and fails if the process is killed or ends in an error, if frame compute p99 is missing or
  reaches 1,000 ms, or if any loss counter is set. 10,000 aircraft is above the real whole-US peak held in one
  process (7,378 live tracks, 17 Nov 2026). `docs/DISASTER_FLOOR.md` holds the sweep that set the figure (2 Dec
  2026, laptop core: 10,000 aircraft at 112.6 ms p99, killed for memory at 12,000). Not covered: the real recorded
  hour on one core, drawing the scope, and the count of facilities one node carries, which follows from each
  facility's share of the national load.

- **OA-MEAS-006** `regional-scale-load --whole-nas --record DIR --grade-files` also writes `DIR/flights.tsv` (row w5-03,
  `docs/design/SHADOW_COMPARISON.md`): a line with the update's time in Unix ns for each flight of the session's flight
  table the first time the table shows it, and again each time one of these fields changes: GUFI, Mode S address, centre,
  callsign, plan state, assigned altitude (form and two values), interim altitude, owner unit and sector, handoff state
  with its from, to and accepting units, and the doubt bits. The file is read from the frame the session already makes;
  nothing is added to the table or to any frame, and no pinned digest moves. A run with SFDPS plans also prints the flight
  driver's own accounting (events seen, applied, refused by the adapter by reason, refused by the table by operation and
  reason), read from the driver. Test
  `a_flight_is_written_when_first_seen_and_again_only_when_a_compared_field_changes`.

- **OA-MEAS-007** The shadow comparison (`shadow-compare`, `tools/oa-fresh-day`) gives every difference one class of a
  closed list, and a difference that no class accounts for is `unexplained`. The classes are about the input data and
  the known limits of the session, never about its results. Of the reference record: a track that is coasting, a track
  starting or ending (`new` or `drop`) whose velocity and altitude are both exactly zero (no measurement), a STARS
  assigned altitude of 0 (none assigned), and a speed more than 20 kt from the aircraft's own ADS-B ground speed while
  ours is within 20 kt of it (same aircraft by address, or by the nearest track with no contradicting track angle), and a track angle more than 15 degrees from the aircraft's own ADS-B track while ours is within 15 degrees of it and the speeds agree (same aircraft by address only: a record set against the nearest track has no aircraft of its own, and the arbiter would be ours by construction). Of the input: the aircraft on the ground, no ADS-B report
  of the aircraft within 10 s, a hole in the clip, a VFR code 1200 aircraft (STARS tracks few of them), a position in a
  1 degree cell and 5,000 ft altitude band that holds fewer than 100 reference records, a flight of
  another centre (the session keeps only its own), a callsign not in the SFDPS capture, a feed message older than one already received of the session's own centre's copy (the only copy it keeps), a field the decoder refused, an handoff event
  for which no offer naming the unit was published, an offer naming the unit that is in another centre's copy of the flight, a plan that carries no Mode S address in the feed, and an altitude form that is not
  compared. Of the session's own rules, with the driver's count of refusals as evidence in the report: a plan
  completed, cancelled or dropped on first sight, which a STARS plan's join takes too. Of the run itself: every message of the plan until then ended it and the
  session held it only later, and a message received after the last update of the run, which the session was never fed.
  Of the reading: an offer replaced within 1.5 s by another offer or update which the record shows, the record being read
  once a second. Also of the reading: an offer retracted or taken within a second of it, and an offer completed or a unit
  in control inside the 5 s before the record was read.
  Of what the aircraft had reported by the record's time: no report in the 60 s before it, or fewer than two in the 60 s to
  a second before (OA-TRK-011); speeds and tracks, the reference's and ours, that it each reported within 15 s, the
  positions within 1 NM. Of a sample of ours that is in cover and has no STARS record: an address that is not ICAO's, the
  last report 10 to 60 s old (our track coasting), or a report within 10 s and STARS records of the aircraft at other
  times only, or at none; with no report in 60 s it is unexplained. Of what the centre's copy published: nothing of the
  flight 5 s before the record (the flight of the GUFI the STARS plan carries, else of its name); a STARS assigned
  altitude that a message stamped earlier but received later carries while ours is the later stamp's (the feed's order);
  a first controlling unit named under 5 s before the sample while we show none; an address that the aircraft broadcasting the name does not use, which ours is; a STARS
  assigned altitude published earlier, later or never while ours is the newest; none published yet; and of ownership, no
  controlling unit named, the holder STARS shows named within 60 s, a centre or a terminal unit named that we show,
  and `???` as the newest unit, the owner then kept and in doubt (OA-FLT-018).
  A class is added only by an amendment of the page that names why it is about the input or a known limit.
  Where an unexplained pair of a STARS radar record with no address, or a speed pair that suspects the tracker, is left,
  the report also says whose velocity is off (`path` lines): the motion the reference's own positions of the track make
  between two of them 20 to 40 s apart around the record is set against the velocity each side states, within the limits
  of the track figures, and ours against the motion of our own positions, so that a velocity of ours off both paths (a
  finding, listed) is told from two tracks on different paths. A finding and a suspect say the state of the flight:
  turning, just started, sparse reports or steady. These lines change no class and no count of the figures.
  Three classes are given at that stage to a gross matched pair no other class named. Another aircraft: the record is not
  of our track's address, and either its beacon code and the one our aircraft squawked (to 5 s after the record) differ,
  neither being 1200, or a reference record of our address within 5 s stands more than 1 NM from this one, carried along
  our track to its time; an altitude or a path never says it. STARS velocity disproved: the record is of our aircraft
  (its address, or with no address the same code, not 1200) and within 1 NM of our track, and its velocity is off both
  the motion of the reference's own positions and the aircraft's own ground speed and track (within 5 s), while ours
  agrees with both, within the limits of the track figures; one of the two alone settles nothing. A record flagged
  coasting keeps that class alone. Where both agree with the reference's velocity and neither with ours, the pair stays
  unexplained and is counted as a finding. STARS velocity of earlier: the record is of our address or of none, within 1 NM
  of our track; of the aircraft's velocity reports within 5 s of it the two nearest both agree with ours and neither with the
  reference's (two, so that one bad report says nothing; no more, as a turning aircraft's reports part within seconds);
  a report of the 30 s before agrees with the reference's; and the track is shown to be this aircraft's, by
  address or code as above, or by two or more of the reference's own positions within 60 s, each within 1 NM of a place
  the aircraft reported from 30 s before to 10 s after it. 30 s is a new limit: long enough for the lag of a turn, and
  short of the minute in which a turning aircraft passes most headings. Known limit: two radar records of one aircraft
  more than 1 NM apart, one with no address, are told as another aircraft. A speed or a track-angle class given on the
  aircraft's report alone is taken back where the reference's own positions contradict it: their motion agrees with the
  reference's speed, or angle, and not with ours, within the same limits. The pair then takes what the classes above say of
  it, or is unexplained. A cause that is a fault of ours is named, in words that begin with `ours:`, is counted as ours and
  never with the reference's, and is not left out of the agreement. Three are named, of a pair of one aircraft within 1 NM
  whose velocity differs. A turn rate carried on after a gap: ours is off the aircraft's next velocity report within 5 s,
  or with none its last, and either no report has come for over 3 s while ours, which agreed with the last one when it
  took it, has since turned over 5 degrees; or none for over 5 s and it was turning (its track angle changed by over 5
  degrees) in the 15 s before the last. A turn read across a gap: ours is off the same report, a gap of over 5 s ended in
  the last 30 s, the aircraft turned across it, and ours stands more than 15 degrees past the last report the same way. A
  report far off after a gap moved the speed: ours is over 20 kt off that report's speed; in the 30 s before, the first
  report after a gap of over 3 s was more than 250 m from our track carried to its time, and our speed after it was over
  20 kt off that report's. The record holds no time of our last applied report, so the aircraft's reports stand for it: a
  report we refused counts as heard, and a class is given no more often for that. One class says that our filter follows
  the reports, and not that they are right: the aircraft's velocity reports within 5 s before and within 5 s after the
  record each agree with ours and not with the reference's; it is taken back where the reference's own positions agree
  with its velocity and not with ours. Another says the same of position: the record, over 1 NM from ours and of our address or code, is over 1 NM too from where the aircraft's reports within 5 s before and after it put the aircraft at its time, and ours is within 0.25 NM of there. The reference's faults are judged first. Of the unexplained pairs within 1 NM the report counts, apart from the causes, those neither side
  can be judged on, by the first of: the record is not shown to be our aircraft's (as above); fewer than two velocity
  reports within 5 s, ours still the last one reported in the 60 s before; each velocity agrees with one of the two
  nearest reports, ours with the nearest. Where fewer than two are near and ours has left the last report, that is
  counted as a finding and is no reason. It says what is left with no cause and no reason. Tests:
  `a_reference_velocity_is_disproved_only_by_both_its_path_and_the_report`,
  `another_aircraft_is_told_only_by_its_code_or_by_our_address_elsewhere` (`own_path_tests.rs`),
  `an_earlier_velocity_of_the_aircraft_is_told_only_when_it_reports_ours_now`,
  `a_class_of_the_report_alone_stands_unless_the_reference_path_contradicts_it`,
  `what_cannot_be_judged_says_why_and_what_points_at_us_does_not`,
  `a_turn_carried_on_without_reports_is_named_as_ours`,
  `a_turn_carried_past_the_report_after_a_gap_is_named_as_ours`,
  `a_turn_made_since_the_last_report_with_none_after_is_named_as_ours`,
  `a_speed_moved_by_a_far_report_after_a_gap_is_named_as_ours`,
  `a_velocity_borne_out_by_the_reports_on_both_sides_only_is_said_to_follow_them`,
  `a_flight_whose_every_message_ends_the_plan_is_ended_on_first_sight` (`causes_tests.rs`),
  `a_position_the_reports_put_the_aircraft_at_is_told_from_one_over_the_limit_away`,
  `the_reasons_are_counted_apart_from_what_points_at_us` (`own_path_tests.rs`),
  `what_the_paths_settle_leaves_the_unexplained`, `a_fault_of_ours_is_named_and_still_counts_against_us`
  (`shadow_tests.rs`).
  Those figures are of the flight table. What was on the scope is counted beside them, in `judged.txt`: of the same offers
  and completed handoffs, those of a flight whose aircraft gave a report within 10 s of the message, and of those the
  ones for which the frames had made the flight's full block with its data on a track, a limited one, or none,
  at that time or within 2 s after. Tests:
  `a_handoff_counts_the_block_the_flight_had_at_the_offer` (`shadow_scope_tests.rs`).
  The handoff events are read as OA-FLT-088 says the record takes them. Two figures say
  what a sector would miss: the handoffs the session's center completed (an acceptance or a take of control in its own copy,
  one unit told again inside 60 s counted once) that the record did not show within 30 s as the acceptance or the new owner,
  and the offers that copy published (initiation or update) that the record did not show within 30 s; each one missed is
  listed. A completion the record shows only as that unit's own next offer, a handoff held from it, counts as shown, and
  in a count of its own: only the unit that has the aircraft can offer it on. The SFDPS feed is an input of the session, so these show that its handoffs are carried and are no independent
  agreement. Every figure prints what was compared, what agreed, each class's count and the unexplained count. Tests: the class
  order and names, a gross difference's class (ground, coasting before ground, a track starting or ending with zero velocity and altitude), an address the session never tracked
  (no ADS-B against unexplained), our tracks found in the reference (by address, by gate, class by code, cover by altitude band),
  another centre's flight counted apart and a flight the session lacks as a difference, an acceptance with no offer in
  the run, completed handoffs and offers the record never showed, a replaced offer and a completion offered on, a flight that ended on first sight at the sample, and an angle-only difference settled by the aircraft's own ADS-B track (by address; the arbiter's side counted).
  A comparison is of one center (`--center`, one of the twenty en route centers of the 48 states, Jacksonville when none
  is named): only that center's copy of the feed judges the record, and positions are taken inside that center's box.
  The run takes the same flag and refuses a map package of another center. The two figures of what a sector would miss
  also count apart what was missed in the first 15 minutes of the run, when a session that started cold in the traffic
  holds less than one that ran on. `all_centres.py` beside the tool runs the centers' sessions, `--at-once` at a time,
  each followed by its comparison, at most two at a time. It prints first, for each center and the country, the plans on
  a wrong aircraft (matched without the address, which only checks), the completed handoffs lost, the differences with
  no cause, apart those neither side can be judged on, and apart those whose cause is ours; a center that did not end is
  named and never counted as 0. Started again it runs no center that is done and no
  session whose record is whole, and it stops itself at 60 GB written in all or under 60 GB free. It starts nothing while
  under `--min-free-gb-memory` (8 GB) of memory is available; under half of that for 30 s it stops the session started
  last, never the only process, and runs it again from its beginning. A process killed by something else, as the kernel
  does for memory, is named as stopped. Its last lines are the peak memory of each session and comparison. Limit: it
  stops no comparison. A run with the flight
  feed alone (`--no-traffic`) says so in the table's heading. Tests: `test_all_centres.py`; a center by name and its codes, the
  report of another center, the refused package and the refused name.
  The comparison takes several centers at once (`--center ID,ID`, a record and a report in a folder of each), one center
  after another. It holds a center's SFDPS messages and flight table for the whole run and reads its tracks, STARS
  records and ADS-B reports a piece of the run at a time; a run compared in pieces gives the files of the run compared
  whole. A piece opens only the STARS recordings that can hold its frames, and reads of a clip only up to the first
  frame past it, or nothing when the clip ends before it: the frames of an `oa-adsb-clip` output are in time order, and a
  clip that was not would lose what stands out of order. `all_centres.py` splits the SFDPS recordings in one reading into
  those of each center, of the messages that name
  that center and those that name none, which its session reads; the session's record is that of a run on the whole
  recording, but for the count of other centers' copies it was not given. A session on a clip of a wider area takes it
  cut to the center's box as it is read (`--cut-to-center`), so no cut of each center is written; the comparison of such
  a run takes the same flag, and counts as ADS-B given to the session only what is inside the box. Tests: a payload cut
  to a box; a frame cut to a center gives the comparison the reports inside its box only; a run compared in two pieces
  gives the files of the run compared whole; a piece opens only the STARS recordings that can hold its frames; a clip
  that ends before the window is not read, and reading stops past it.

- **OA-MEAS-008** Each figure of the shadow comparison says on what basis it was made. `independent`: the reference is
  not an input of the session (STDDS records with `adsb` false against our tracks; the STARS association of a plan
  to an address and the STARS assigned altitude against the session's flight data; our tracks found in the STDDS
  records). `consistency check, not evidence`: the reference is an input of the session, or nothing in the feed says it
  is not (SFDPS flight data, SFDPS handoff events, SFDPS positions, STDDS records with `adsb` true). Agreement is
  reported as evidence only for the first kind. An output neither feed publishes (conflict alert, MSAW and the like;
  handoff events in STDDS, which carries a handoff type but no event) is a figure that says `not published in the feed; cannot be compared
  (HOLE)` with the evidence, and no proxy is made for it. The STARS plan is joined to an ERAM flight by the SFDPS GUFI
  it carries (`enhancedData/sfdpsGufi`, the `FDPS_GUFI` of the SFDPS flight) before the callsign, and who holds the
  track (`flightPlan/cps`, the centre `C` or a terminal position symbol) is set against our owner as an independent
  figure. An SFDPS position is judged as the aircraft of the address ERAM's
  ADS-B target of that flight carried (`ADSB_02M_52B`), a flight given two having none, and only with no such address as
  the aircraft of the Mode S address published for the plan
  (`the_address_of_erams_adsb_target_is_six_hex_digits_after_its_mark`,
  `a_position_is_of_erams_adsb_target_before_the_address_filed`).
  Tests: `a_reference_with_no_independence_flag_gives_one_consistency_figure`,
  `the_report_names_the_basis_and_a_hole_says_what_is_missing`, the SFDPS flight-data and handoff figures, the STARS
  join and altitude figure.

- **OA-MEAS-009** The values the shadow comparison uses are fixed in code (`tools/oa-fresh-day/src/shadow.rs`) and are
  not changed after a run's figures are seen: an ADS-B report within 10 s of a record counts as the session's input
  for it; our flight record is read 5 s after an SFDPS message and a later message of the flight inside those 5 s
  supersedes the sample (a message of the session's own centre's copy: no other copy supersedes one or dates it); the first 120 s of a run are not compared; one sample of each of our tracks a minute is looked
  for in the reference, found by a record of its address within 30 s or by a record inside the 1 NM gate; a 1 degree cell
  is covered by radar at an altitude band of 5,000 ft with 100 records or more over the run; an ADS-B ground speed within 5 s of a record is its arbiter. The gate and the gross-difference limits are those of
  `docs/design/FRESH_DAY.md`. All of them are ours (the page says why for each). Tests:
  `near_finds_a_time_inside_the_margin_and_not_one_a_millisecond_outside`,
  `a_hole_in_the_clip_is_a_gap_only_over_twenty_seconds_and_only_between_reports`,
  `a_message_followed_by_another_inside_the_lag_and_one_older_than_a_received_one_are_not_samples`.

- **OA-MEAS-010** The recordings the shadow comparison and `feed-census` read are opened through the sealed guard, chosen
  by the start time in their names and cut to a half-open window of receive time: a recording whose successor starts at
  or before the window, or that starts at or after its end, is not opened, and a frame outside the window is not parsed.
  `feed-census` prints element and field names, counts and the values of small code fields, and no callsign, address,
  position or time of any message. Tests: `a_recording_name_gives_its_start_time_and_a_name_with_none_gives_none`,
  `the_window_is_half_open`, `the_root_of_a_message_is_its_first_element_without_prefix`,
  `a_tally_keeps_forty_values_and_counts_the_rest_apart`.
