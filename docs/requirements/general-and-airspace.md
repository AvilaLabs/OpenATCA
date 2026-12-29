# General and airspace

## M0 — Airspace foundation

### General

- **OA-GEN-001** All crates forbid `unsafe` code.
- **OA-GEN-002** No crate depends on any external crate, including dev-dependencies.
- **OA-GEN-003** Every parser rejects an input that exceeds a stated limit (record length, field
  length, record count, string length) with an error naming the source, line and limit.
- **OA-GEN-004** No parser panics on any input. Arbitrary byte input produces either a value or
  an error.
- **OA-GEN-005** Every struct held in quantity as an array element asserts its exact size at
  compile time, and every index type is four bytes with one shared `NONE` sentinel (RULESET A4,
  A7).
- **OA-GEN-006** The named-proof runner records its pinned tool versions and rejects mismatched
  versions, source bindings or scoped loop diagnostics. Scoped loop presets accept only a
  registered complete identity family at the declared bounds. In fail-fast mode, the suite stops
  launching proofs after a non-passing result, reports its diagnostics, records remaining selected
  proofs as `NOT_RUN`, and cannot report an overall pass.

### CSV (oa-csv)

- **OA-CSV-001** Parses RFC 4180: quoted fields, doubled quotes inside quoted fields, CRLF and
  LF line endings, embedded newlines in quoted fields.
- **OA-CSV-002** Fields are accessed by header name; a missing column is an error naming it.
- **OA-CSV-003** Errors report the 1-based physical line number of the offending record.
- **OA-CSV-004** Rejects a record whose field count differs from the header's.
- **OA-CSV-005** A UTF-8 byte order mark is skipped however the reader splits it across reads, and bytes that
  start like one but are not one are read as data.

### Geodesy (oa-geo)

- **OA-GEO-001** `LatLon` rejects latitude outside [-90, 90], longitude outside [-180, 180],
  and non-finite values.
- **OA-GEO-002** Converts degrees/minutes/seconds/hemisphere to decimal degrees, rejecting
  minutes or seconds outside [0, 60).
- **OA-GEO-003** Solves the WGS-84 inverse problem (distance, initial and final azimuth) with
  error below 1 mm against published reference values (GeographicLib test set).
- **OA-GEO-004** Solves the WGS-84 direct problem with error below 1 mm against the same
  reference values.
- **OA-GEO-005** Handles nearly antipodal and coincident points without failing to converge.
- **OA-GEO-006** Point-in-polygon for polygons whose edges are geodesics, correct for points on
  either side of every edge of the ZAU boundary.
- **OA-GEO-007** Computes the maximum separation between a geodesic and a rhumb line joining the
  same two points.
- **OA-GEO-008** In the local east-north frame (`aeqd`) a true velocity at the frame origin converts to
  the frame by the analytic differential (east times sphere radius over prime-vertical radius, north
  times it over the meridian radius) and back to 1e-6 m/s, at origin latitudes 45, 89, 89.99 and 89.9999
  degrees in both hemispheres; no finite displacement is used.
- **OA-GEO-009** The local differential of the projection at a plane point (plane step to true east and
  north metres) equals a fine central difference of the inverse projection at 45, 89, 89.99 and 89.9999
  degrees and in the south, and the velocity conversions apply that matrix and its inverse.
- **OA-GEO-010** At exactly a pole east and north are those of the limit along the frame origin's own
  meridian: east is the origin's east, north continues along that meridian through the pole. The
  differential there is finite, for the pole as origin and as a point, and mirrors in the south.
- **OA-GEO-011** The differential of a change of frame at one physical point needs no east or north; it
  agrees with the true-axes differentials of the two frames and its round trip is the identity, at
  midlatitude and near a pole.
- **OA-GEO-012** A covariance is carried through a linear map as `M S M^T`.
- **OA-GEO-013** The inverse projection refuses (returns no point for) a distance from the origin that
  is not finite or is within `ANTIPODE_MARGIN_RAD` (OA-GEO-017) of half the sphere's circumference; a huge
  finite east or north does not overflow into a NaN position.
- **OA-GEO-014** The crate's production sources call no platform maths function (`sin`, `atan2`,
  `hypot`, `powf`, `mul_add` and the rest of a fixed list); the elementary functions are
  `oa-math`'s, so a result is the same bits on every IEEE-754 machine. The check is itself tested
  against a planted call.
- **OA-GEO-015** The small-angle kernels (sine and cosine to 0.25 rad, arctangent to 0.2, the angle
  of a sine and cosine pair) agree with `oa-math` to a few units in the last place over their
  range, and hand over to `oa-math` outside it.
- **OA-GEO-016** The local frame's forward and inverse projection agree with the library-function
  form to 2e-12 degrees and 2 micrometres at every origin latitude and out to 12,000 km; a frame
  recentred a hundred thousand times from the sine and cosine of its latitude carried with it keeps
  them within 1e-13 of those of its origin, and a point that cannot carry them (near a pole, across the
  antimeridian, far from the origin) takes the frame `frame_new` makes.
- **OA-GEO-017** The chart's domain is the angular distance `c < PI - ANTIPODE_MARGIN_RAD` (1e-5 rad, 64 m) about the
  origin, where the tangential scale `sin c / c` is 3.2e-6 or more and the 1e-6 floor an earlier version
  put under it is never reached. `unproject` and the differentials (`try_frame_to_true`, `try_frame_from_true`,
  `try_frame_change`) refuse past it with `None`; `frame_to_true`, `frame_from_true`, `frame_change` and the
  velocity conversions then return NaN. Inside it the differential is exact, with no floor.

- **OA-GEO-018** Ellipsoid flattening accepts both endpoints of [0, 0.01] and rejects the next
  representable value above the upper endpoint.
- **OA-GEO-019** The direct problem rejects a non-finite distance or azimuth with an error naming
  the invalid quantity.
- **OA-GEO-020** Degree sine and cosine return exact quadrant values with positive zero at axes.
- **OA-GEO-021** Degree arctangent returns exact axis and diagonal angles and preserves the sign
  of zero when it determines the half-turn direction.
- **OA-GEO-022** Angle normalization uses (-180, 180], while the compensated remainder retains
  the sign of an exact half-turn.
- **OA-GEO-023** Compensated angle differences preserve the direction of exact half-turns.
- **OA-GEO-024** The compensated sum retains a unit lost when adding it to a much larger value.
- **OA-GEO-025** Sub-grid angular cleanup preserves signed zero and angles outside its grid.
- **OA-GEO-026** A displayed geodesy error retains the failed quantity or supplied refusal reason.
- **OA-GEO-027** Oblique WGS-84 rhumb lengths and courses agree with independent meridian and
  isometric-latitude integrals, including near a pole and across the antimeridian; the direct
  problem reaches the reference endpoint within 1e-8 degrees.

- **OA-GEO-028** The closest-point fallback scan agrees within one micrometre with analytic
  spherical distances for an on-segment point, an interior perpendicular foot and a nearest endpoint.

### Elementary functions (oa-math)

- **OA-MATH-001** `sin`, `cos` and `tan` are faithfully rounded (error below 1 ulp, measured
  against a correctly rounded mpmath reference) for every finite argument tested, including
  arguments near multiples of pi/2, the hardest known cases for argument reduction, subnormals and
  magnitudes up to the largest finite double.
- **OA-MATH-002** `atan`, `asin`, `acos` and `atan2` are faithfully rounded over their whole
  domains against the same kind of reference, including arguments near 1, subnormals and ratios
  beyond 2^60.
- **OA-MATH-003** `exp` and `ln` are faithfully rounded over their whole domains, including the
  subnormal results of `exp`, the overflow and underflow limits, subnormal arguments of `ln` and
  arguments near 1.
- **OA-MATH-004** `pow` is faithfully rounded wherever the result is finite or subnormal, including
  where |y ln x| is near the overflow limit, huge exponents with x near 1, negative x with integer
  y, and subnormal results.
- **OA-MATH-005** `hypot` and `cbrt` are faithfully rounded over their whole domains: `hypot` with
  no intermediate overflow or underflow and the result overflowing only when it does not fit,
  `cbrt` for both signs and subnormals.
- **OA-MATH-006** `sin`, `cos`, `sin_cos` and `tan` return the IEEE special values: signed zeros
  are preserved by `sin` and `tan`, an infinite argument gives NaN, a NaN argument gives NaN,
  subnormal arguments return `x` (`sin`, `tan`) or 1 (`cos`), and the largest finite argument is
  reduced rather than rejected.
- **OA-MATH-007** `atan`, `asin` and `acos` return the IEEE special values: `atan(+-inf) = +-pi/2`,
  signed zeros preserved by `atan` and `asin`, `acos(1) = +0`, `acos(-1) = pi`, an argument
  outside [-1, 1] or NaN gives NaN.
- **OA-MATH-008** `atan2` follows C99 Annex F for every combination of zeros (of either sign),
  finite values, infinities and NaN, and returns the correctly signed result for ratios that
  underflow or overflow.
- **OA-MATH-009** `exp` and `ln` return the IEEE special values: `exp(+-0) = 1`, `exp(+inf) = +inf`,
  `exp(-inf) = +0`, overflow to `+inf` above 709.782712893384, underflow to `+0` below
  -745.1332191019411; `ln(+-0) = -inf`, `ln(x<0) = NaN`, `ln(+inf) = +inf`, `ln(1) = +0`.
- **OA-MATH-010** `pow` follows C99 Annex F for every combination of zeros, ones, negative bases,
  odd and even integer exponents, non-integer exponents, infinities and NaN, including
  `pow(x, +-0) = 1` and `pow(1, y) = 1` for NaN operands.
- **OA-MATH-011** `hypot` returns `+inf` when either argument is infinite even if the other is NaN,
  and `cbrt` and `powi` return the IEEE special values for zeros, infinities, NaN and the extreme
  exponents `i32::MIN` and `i32::MAX`.
- **OA-MATH-012** Over 200,000 inputs of every magnitude, `sin(x)^2 + cos(x)^2` is within 4.5e-16 of 1.
- **OA-MATH-013** `sin_cos(x)` equals `(sin(x), cos(x))` bit for bit for every input tested,
  including NaN and infinity bit patterns.
- **OA-MATH-014** `atan2` returns a result in the half-plane of the sign of y and in the correct
  half of it for the sign of x, is odd in y bit for bit, and satisfies atan2(y, -x) = pi - atan2(y, x)
  and agreement with `atan(y/x)`.
- **OA-MATH-015** `exp(ln(x))` returns `x` to within the conditioning of the round trip, and
  `asin(sin t)`, `acos(cos t)`, `atan(tan t)`, `cbrt(x)^3`, `hypot` and `pow(x, y) * pow(x, -y)`
  agree with their identities to within a few ulps.
- **OA-MATH-016** `powi(x, n)` gives exact results where the exact result is representable: every
  power of two from 2^-1074 to 2^1023 (subnormals included) from either sign of `n`, and small
  integer powers.
- **OA-MATH-017** `tan(x)` agrees with `sin(x) / cos(x)`, and `pow` agrees with `sqrt` and with
  `x * x` for the exponents 1/2 and 2, to within a few ulps.
- **OA-MATH-018** A hash of the output bits of one million evaluations across all functions on a
  fixed pseudo-random input sequence equals a pinned value; the same value is produced on every
  target the crate is built for (x86-64 and wasm32 checked).
- **OA-MATH-019** The crate sources contain no call to a platform maths function (`sin`, `exp`,
  `powf`, `floor`, `mul_add` and the rest of a fixed list, as methods, `f64::` calls or bare
  `f64::` paths used as values), no float `%` (only the listed integer shifts and the exact `fmod` line of `rem_euclid`), no `unsafe`, and the
  manifest lists no dependency; the check is itself tested against planted calls.
- **OA-MATH-020** Every NaN returned has one fixed bit pattern (positive quiet NaN), whatever the
  NaN bits of the input.
- **OA-MATH-021** Every function has a fast path in plain double arithmetic whose error bound is
  derived in the source; it answers only when the rounding of the result is certain, and otherwise
  the double-double path answers. Over at least one million random inputs per function (typical
  ranges, the full range of exponents, near 1, exact results) and the edge values, the public
  function and the fast path (when it answers) equal the double-double path bit for bit.
- **OA-MATH-022** The fast path answers for at least a stated fraction of the committed reference
  inputs and of 300,000 random inputs of a typical range, per function (sin/cos 0.97, `sin_cos`
  and `tan` 0.94, atan, atan2, asin, acos 0.97, exp 0.95, ln and hypot and cbrt 0.99, pow 0.91
  on the random inputs; 0.38 to 0.97 on the committed inputs, which are mostly extreme).
- **OA-MATH-023** On the committed reference data the maximum error of every function is at most
  0.5 ulp plus 1e-5 and no result differs from the correctly rounded double (`pow`: at most one
  case, a result within 2^-70 of a midpoint); the check fails when one result is moved by one ulp;
  the 600 arguments below 2^19 closest to a multiple of pi/2 give correctly rounded sin, cos and
  tan.
- **OA-MATH-024** `powi(x, n)` never forms the power of opposite sign first: it is `m^|n|` in
  double-double (reciprocal for negative `n`) times `2^(e n)` with `x = m 2^e`, rounded once, so
  `powi(2, -1024)` is the subnormal 2^-1024 and `powi(2, -1075)` the tie 2^-1075, which rounds to zero.
- **OA-MATH-025** `powi(NaN, 0) = 1`; every other NaN result of `powi` is the canonical NaN, whatever
  the payload or sign of the input.
- **OA-MATH-026** `scale_round` decides a subnormal half-way case from both parts of the
  double-double: a low term below (above) the tie rounds down (up) even when the sum of both rounds
  to the tie.
- **OA-MATH-027** `hypot(x, x)` for `x = from_bits(A*B)`, `A = 54,608,393`, `B = 38,613,965`
  returns `A*A` as bits, the exact value being just below a half-way case.
- **OA-MATH-028** `powi(x, n)` agrees with `pow(x, n)` to within two ulps over random bases and
  exponents up to 10,000 in magnitude.
- **OA-MATH-029** The helpers the fast paths build on are exact where they say so: the square, the
  cut product and the product with a multiple of 1/16 equal the exact double-double product (the
  cut product up to 2^-77), the multipliers of the `ln` table have at most 12 significant bits, the
  quadrant sign bits of `sin` and `cos` follow the quadrant table, and the case tables built at
  compile time equal the same double-double sums made at run time.
- **OA-MATH-030** Proved (Kani, `quadrant_signs_follow_the_quadrant_table`): for every quadrant 0 to 3 and
  every sign bit of y and of x, `sin_sign` and `cos_sign` equal the quadrant table (sin negative for y,
  never, not y, always; cos the sine of the next quadrant).
- **OA-MATH-031** Proved (Kani, `magic_number_rounds_half_even`): for every double of magnitude below 2^51,
  the magic-number sum with 1.5 * 2^52 leaves the value rounded to an integer, ties to even, in the low
  bits (`magic_int`) and as the double `t - ROUND_MAGIC`.
- **OA-MATH-032** Proved (Kani, `cut_split_halves_are_exact_and_short`): the split of `two_prod_cut` gives
  a high half of at most 26 bits and a low half of at most 27 bits of the mantissa, each exact, whose sum
  is the input, for every normal double whose low half is normal.
- **OA-MATH-033** `rem_euclid(a, b)` equals the standard library's `f64::rem_euclid` bit for bit on two
  million inputs (bearing wraps, mixed signs, arbitrary bit patterns, wide exponent range) and on the
  edge values, a NaN result excepted, which has the crate's one fixed bit pattern.
- **OA-MATH-034** `canon_nan(x)` returns the one fixed NaN (`0x7ff8000000000000`) for every NaN, including those
  an invalid operation makes at run time (`0.0 / 0.0`, `inf - inf`, `inf * 0.0`, `oa_ieee::sqrt(-1.0)`, tried
  under `black_box` so the compiler cannot fold them), negative and payload NaNs, and every other value
  (signed zeros, subnormals, infinities) unchanged bit for bit.
- **OA-MATH-035** `cmp_canon_f64`/`_f32` order two floats by the IEEE-754 total order after both went through
  `canon_nan` (`-inf < negatives < -0.0 < +0.0 < positives < +inf < NaN`, every NaN equal to every other, a
  negative or payload NaN included); `is_sign_negative_canon_f64`/`_f32` read the sign bit after `canon_nan`
  (true for `-0.0`, false for every NaN); `copysign_canon_f64`/`_f32` give the magnitude of the first
  argument with the sign of the second after `canon_nan` (a NaN magnitude gives the canonical NaN);
  `signum_canon_f64`/`_f32` give `1.0` or `-1.0` by the sign bit (`-1.0` for `-0.0`) and the canonical NaN for
  any NaN, tested over every kind of value. Code calls these in place of `total_cmp`, `is_sign_negative`,
  `is_sign_positive`, `copysign` and `signum`, whose results depend on the sign and payload of a NaN (see
  OA-TRC-247 and OA-TRC-260).
- **OA-MATH-036** `min_f64`/`max_f64`/`clamp_f64` and the `f32` forms ignore a NaN argument (the other is
  returned; two NaNs, or a NaN `x` in `clamp`, give the canonical NaN), return `-0.0` from `min` and `0.0`
  from `max` for the two zeros in either argument order, and never panic (`clamp` with `lo > hi` gives `hi`).
  Tested for every combination of sign, zero, infinity and NaN. Core code calls these in place of the
  float `min`, `max` and `clamp` (see OA-TRC-251).
- **OA-MATH-037** Outside `order.rs`, no source of `oa-math` calls `total_cmp`, `is_sign_negative` or
  `is_sign_positive` (method, path call or path as a value): the sign and order of a NaN come from the `*_canon_*`
  functions only. The purity scan fails on one, and a planted-detection test shows the matcher finds each form.
- **OA-MATH-038** `hypot` was split into the operand ordering (`order_by_bits`), the first step of the
  slow path (`hypot_slow_operands`), the double-double core (`hypot_dd`: `dd_operands`,
  `hypot_dd_root`, `scale_round`) so that each is proved apart: the split code equals the code before it
  bit for bit (`fast`, `slow` and `hypot`, on a million inputs: zero, subnormals, the limits of the fast
  paths, the domain edge 5e7, ratios near 2^-60, arbitrary bit patterns). The reference-data tests of
  OA-MATH-005 are unchanged.
- **OA-MATH-039** Proved (Kani, `root::proofs`), for finite `x` and `y` with `|x|, |y| <= 5e7`, the parts of
  `hypot` that do not depend on an exact product: the ordering (`hypot-operands-ordered`), the first step
  of the slow path (`hypot-slow-operands`), the scaling of the operands (`hypot-dd-operands`), the sum of
  two squares given bounds on their parts (`hypot-dd-sum`) and the scaling back (`hypot-scale-round`).
  Not proved, each over 10 minutes in CBMC (registered disabled): the exact square of a scaled operand
  (`hypot-dd-square`), the double-double root (`hypot-dd-root`), the plain fast path
  (`hypot-fast-plain`) and the scaled fast path (`hypot-fast-scaled`); all four need the exactness of
  the Veltkamp-split products, which is a multiplier-equivalence problem for the SAT solver. So
  `hypot` finite and not negative on that domain is not proved.

### NASR (oa-nasr)

- **OA-NASR-001** Validates each NASR CSV file against the FAA's `*_CSV_DATA_STRUCTURE.csv`:
  every column present, maximum lengths, numeric types, nullability. Violations are collected,
  not fatal, and reported with file, line and column.
- **OA-NASR-002** Parses ARTCC boundaries (ARB) into ordered point sequences per facility and
  stratum (HIGH, LOW, and FIR/CTA/UTA types).
- **OA-NASR-003** Parses fixes, navaids, airports, runways and runway ends with positions
  computed from DMS and checked against the published decimal value.
- **OA-NASR-004** Parses airways with ordered segments, minimum enroute altitudes and gap flags.
- **OA-NASR-005** Parses STAR and DP route structure with transitions and airport/runway
  associations.
- **OA-NASR-006** Parses class airspace designations per airport.
- **OA-NASR-007** A structure file is read in time that grows in step with its rows: a column listed twice for
  one file (after its name is trimmed) is found by a lookup among the names already read for that file, not by
  a scan of its columns, and is refused with the line of the second row and the file and column named.

### CIFP (oa-arinc424)

- **OA-424-001** Parses the CIFP header record and the cycle of every data record. Records carry
  the cycle of their last change, so earlier cycles are expected; a record whose cycle is later
  than the header's is rejected. (Amended 2026-11-14: the original text, "rejecting a file that
  mixes cycles", contradicted how the FAA codes CIFP.)
- **OA-424-002** Parses airport (PA), runway (PG), VHF navaid (D), NDB (DB), terminal NDB (PN),
  enroute waypoint (EA), terminal waypoint (PC) and localizer/glide slope (PI) records.
  (Amended 2026-11-14: PN added; approach legs name terminal NDBs.)
- **OA-424-003** Parses airway (ER) records into ordered fixes with route type and altitudes.
- **OA-424-004** Parses SID (PD), STAR (PE) and approach (PF) records into ordered legs with
  path-terminator, fix, altitude and speed constraints, keeping continuation records attached
  to their primary record.
- **OA-424-005** Parses class B/C/D airspace (UC) and special use airspace (UR) into boundary
  sequences including arcs and their centres and radii.
- **OA-424-006** Parses Grid MORA (AS) records.
- **OA-424-007** Every field position used is verified by a test against a real CIFP record.
- **OA-424-008** A field outside its character class or range (bearings and courses over 360
  degrees, magnetic variation over 180, section and subsection codes, fix identifiers, the
  IFR flag, the header production flag) is an error naming the field.

### Airspace model (oa-airspace)

- **OA-CORE-006** Airspace model construction accepts caller-provided archive bytes and has no
  project-specific sealed-data dependency. The private `oa-adapt` command owns path policy,
  guarded-opens the input descriptors it consumes, and leaves model algorithms unchanged.
- **OA-CORE-007** Decoder time-window values and their half-open interval operations live in the
  dependency-light `oa-time-window` crate. The five XML codec crates depend on that value crate,
  not on `oa-sealed`, for their production decoder APIs; guarded callers obtain the active window
  through `oa_sealed::sealed_drop_window()`. Global pre-scan and row/frame drop behavior stays
  unchanged.

- **OA-ASP-001** Builds the model for one ARTCC and cycle from NASR and CIFP.
- **OA-ASP-002** Selects every object inside the ARTCC's HIGH or LOW boundary plus a
  configurable buffer, and every procedure of every airport inside.
- **OA-ASP-003** Reports every point present in both sources whose positions differ by more
  than 1 m, with the distance.
- **OA-ASP-004** Reports every reference to a point that cannot be resolved.
- **OA-ASP-005** Reports, per boundary, the maximum separation between geodesic and rhumb-line
  interpretations of its edges.
- **OA-ASP-006** Serializes the model deterministically: identical inputs produce a
  byte-identical snapshot and identical SHA-256.
- **OA-ASP-007** Diffs two snapshots, listing added, removed and changed objects with the
  changed fields.

- **OA-ASP-008** The selection area's bounding filter never excludes a point that is inside the
  area or its buffer: it is correct for areas and volumes crossing the antimeridian and includes
  the poleward bulge of every geodesic edge. A boundary that cannot be turned into an outline is
  an error, never read as "does not touch".

- **OA-ASP-009** A source record that is incomplete or out of range in a way that would change
  its meaning is a build error naming the record, never a stored default: an airspace circle or
  arc without a usable radius, a procedure leg course outside 0 to 360 degrees.
- **OA-ASP-010** An airway leg ends at the next row only when that row belongs to the same
  airway, lies further along it and starts at the point the leg names as its end; otherwise the
  leg has no end point and the report lists it. A gap flag is stored with its leg.
- **OA-ASP-011** A NASR airport and a CIFP airport with the same identifier are merged only
  within 1 NM (`MAX_AIRPORT_PAIR_M`); a farther pair is two objects, listed in the report as a
  disagreement, and the report states the cap.
- **OA-ASP-012** The snapshot writer enforces the limits the reader enforces (ARTCC length,
  file size), so every file it writes can be read back; a model whose column values are out of
  range (coordinates, altitudes, bearings, codes) fails validation.
- **OA-ASP-013** The `oa-adapt` command line rejects unknown, duplicate and valueless flags,
  empty values and malformed identifiers, and parses SHA-256 values as exactly 64 hexadecimal
  digits.
- **OA-ASP-014** A NASR navaid is unique by its own key (id, type, city, state) and is never
  dropped because its derived (ident, region) equals another's: where identities would
  collide, the NASR navaids among them take a scope (the airport of a terminal NDB, else
  state and city). A NASR navaid pairs with a CIFP navaid (D/V, D/B or P/N) only when it is
  the same ident and class and the nearest, within 1 NM (`MAX_PAIR_M`); two CIFP candidates in
  the cap, or one CIFP navaid wanted by two NASR navaids, pair nobody and are reported; a
  farther same-ident navaid is reported with its distance. A CIFP reference resolves by its
  own ident, region, section and airport, never to another station's point.
- **OA-ASP-064** A special-use boundary keeps its source time code and level: `time_code` is
  continuous, part-time (blank in the source) or unknown, and `level` is high, low, both or
  unknown; a boundary from NASR or a controlled-airspace volume, and any other source letter,
  is unknown, never a default. The columns are in the snapshot (format version 2 and later); a version 1
  snapshot is refused with a typed version error.

- **OA-ASP-065** A CIFP or NASR boundary touches the selection area exactly when a point of its
  outline is in the area (inside a polygon or within the buffer of an edge), an outline edge crosses
  an edge of the area, a vertex of the area is within the buffer of an outline edge, or a vertex of
  the area is inside the outline. The outline is the stored boundary as a dense polyline: geodesic
  and rhumb edges as what they are, within 5 km of a point, arcs within 0.2 m of the arc. Two
  boundaries that overlap with no vertex of either inside the other are selected.
- **OA-ASP-066** A MORA cell is selected exactly when it overlaps the area: a polygon vertex lies
  in the cell, or the cell's outline (meridians and parallels) has a point in the area, crosses an
  edge of the area, or comes within the buffer of a vertex of the area; a strip thinner than the
  spacing of any sample grid is not missed.
- **OA-ASP-067** A NASR runway end with a displaced threshold (length above zero) and no
  displaced-threshold coordinate makes no THRESHOLD point (the physical end is not the threshold);
  the report lists its airport and runway as "threshold unknown: displaced, no coordinate". A CIFP
  threshold for the same runway takes precedence and the end is not listed; a displacement of zero
  uses the physical end.
- **OA-ASP-068** Selection uses an arc as stored: the coded radius around the stored centre. The
  report lists, per selected volume, every arc whose coded radius differs from the distance between
  its centre and either end point by more than 93.6 m (0.05 NM, half the 0.1 NM coding unit, plus
  1 m for whole-metre storage and 1e-7 degree positions).
- **OA-ASP-069** A CIFP volume whose records end without the boundary-end marker and whose first
  and last points differ is stored marked incomplete (`Boundaries::incomplete`; the source does
  not say how it closes, so the outline is not precise) and is still selected; a volume that ends
  with the marker, or returns to its first point, or is a single circle, and every NASR boundary,
  is complete. `boundary_is_complete` returns the mark, the diff lists it, and the report lists
  every selected incomplete volume.
- **OA-ASP-070** The snapshot format version is 3 (per-volume completeness added); a snapshot of an
  earlier version is refused with an error that names the version and says to rebuild, never read
  with a default completeness.
- **OA-ASP-071** A procedure resolves a CIFP terminal waypoint (P/C) first to the terminal waypoint
  of its own airport, then to an enroute fix; a terminal waypoint of another airport is never used,
  and a reference that matches neither is unresolved and counted. Two airports' terminal waypoints
  with one identifier and region at different positions are two points (the second scoped to its
  airport) and are not reported as duplicates; a terminal waypoint repeated at one airport with
  different positions is. Runways, localizers and terminal NDBs are looked up by airport the same way.
- **OA-ASP-072** The build computes the AIRAC cycle (28-day, epoch 2026-01-22 is cycle 2601) of the
  NASR effective date and requires it to equal the CIFP header cycle; otherwise it refuses with
  `BuildError::CycleMismatch` naming both cycles. With `allow_cycle_mismatch` (`oa-adapt build
  --allow-cycle-mismatch`) it builds and the model carries the mismatch text (`cycle_override`),
  which is written in the snapshot (format version 4; a snapshot without a mismatch stays version
  3 and byte-identical), shown in the report and listed by the diff.
- **OA-ASP-073** An airport is its identifier plus its ICAO region everywhere in the build: the airport
  registry, CIFP runway, localizer, terminal waypoint, terminal NDB and procedure joins, airport references in
  procedure legs, the order of procedures and `find_proc`. Two airports with one identifier in two regions keep
  their own runways and procedures.
- **OA-ASP-074** Boundary sampling and testing are bounded before any point is made: a boundary needing more
  than `MAX_BOUNDARY_SAMPLES` points, or a sample set whose edge tests would pass `MAX_TOUCH_WORK`, is refused
  with an error.
- **OA-ASP-075** Boundary records sharing a key (source, stratum, facility, multiple, name) merge only when
  identical. Records that differ are a conflict: all are refused, counted (`boundary_conflicts`) and named in the
  boundary notes, whatever the input order.
- **OA-ASP-076** A coordinate whose round-trip error could not be measured is counted (`pos_unverified`) and
  reported, not taken as an error of zero.
- **OA-ASP-077** NASR procedures and class airspace rows whose airport is not in the sources are counted in the
  skipped list.
- **OA-ASP-078** The calendar helper refuses impossible dates: year 1 to 9999, month 1 to 12, a day that exists
  in the month; `airac_cycle` returns `None` for them.

### Sector volume check (oa-sector-check)

This check is a library. No product binary runs it yet, and it has been run only on generated sectors.

- **OA-ASP-079** A set of sector volumes passes only when, in every altitude layer between two consecutive distinct
  floors or ceilings, it covers the facility's boundary exactly once. The test is exact integer arithmetic on
  coordinates in 1e-7 degrees and altitudes in feet (floor inclusive, ceiling exclusive), with edges straight in
  latitude and longitude. Every edge, split at every vertex on it, must cancel against an opposite edge. A gap or an
  overlap one unit wide fails at any coordinate in range, a one-foot gap in altitude fails in that layer, and a gap
  and an overlap of equal area do not hide each other. Volumes of one sector that overlap fail like those of two.
- **OA-ASP-080** Each ring is checked before the layers: at least three vertices, no vertex repeated in a row,
  nonzero area, no self-crossing or self-touching (a hole reached by a slit is one), floor below ceiling, and no
  two sectors with one id. Every faulty ring is named in one run, and while any ring is faulty the layers are not
  checked and the verdict is a failure.
- **OA-ASP-081** The findings name the layer, the points and the owners, in one fixed order that does not depend on
  the order of the sectors in the input. The caller's list holds the first findings in that order and the rest are
  counted. A vertex within the caller's distance of another volume without lying on it is a near miss, counted apart,
  and does not fail the check.
- **OA-ASP-082** An input past any limit (128 sectors, 512 volumes, 512 vertices in a ring, 8,192 vertices in all,
  32 altitudes, 65,536 pieces in a layer, 1,024 listed findings, one degree of near-miss distance, the range of
  latitude and longitude, an edge over half a turn of longitude) is left unchecked with the limit named. It is never
  a pass. The input exactly at the limit is checked.
- **OA-ASP-083** Skipping edge pairs and vertices whose coordinate ranges cannot meet changes no finding, count or
  order: over seeded inputs of overlapping shapes and of tilings with a moved vertex, the report and list equal those
  of the check that tests every pair.
- **OA-ASP-084** An adaptation may be of a terminal facility (row w5-03). Ours. `oa-adapt build --terminal <facility>`
  selects the area of its parent centers (`--artcc`, then each `--parent`) and adds a section: the facility, the
  parents, the codes each parent calls its units by (`--unit <center>:<unit>`, given by whoever builds it, for no source
  we compile from holds them) and the airports it serves, those NASR `ATC_BASE` names it for as approach control, first
  or second provider. The build is refused for a parent that is no center, a unit of no parent or ill formed, a facility
  no airport names, and a served airport that is not an airport of the parents' area. A model with the section is written
  as snapshot version 6; one without it as version 5, byte for byte as before, and a section read is checked as a built
  one.
  - **Limits.** Whether a unit code is the facility's cannot be checked. A session does not yet read the section: on such
    a snapshot it is a session of the first parent center.

## Adaptation package integrity and activation

- **OA-ADAPT-001** An adaptation package manifest is canonical, versioned and bounded. Its exact bytes have a
  SHA-256 identity that must match a separately supplied expected digest. The manifest identifies release,
  facility, change record, reader API range and the schema's exact required component set. Versions 1 and 2
  require exactly the airspace snapshot; version 3 requires that snapshot and one CA preset companion. Unknown schema
  versions, incompatible reader ranges, duplicate or missing components, noncanonical encodings, extra files,
  malformed fields and unsupported paths refuse.
- **OA-ADAPT-002** Route conversion uses an adaptation package only after it is verified.
  - **Reading.**
    - The manifest and component are read through guarded descriptors.
    - The file's identity and declared length are checked before any allocation.
    - The same bytes are hashed and decoded, and the decoded facility must match.
  - **When.** The package is checked again on every verified route command.
  - **Writing.** Package creation returns its pin only after the writes, syncs and read-back
    succeed. A directory left by an error is not provisioned.
  - **Limits.**
    - Identities are checked before and after the reads, which is a point-in-time check: not an
      atomic snapshot, and no lock against hostile replacement.
    - SHA-256 shows agreement with an independently supplied pin. It does not authenticate an
      issuer, and it does not prove the publication was durable.
- **OA-ADAPT-003** `oa-adapt issue` writes the issued manifest of each adaptation version.
  - **The manifest records:**
    - the version;
    - the previous manifest's SHA-256;
    - the change class (`initial`, `routine` or `field-change`);
    - distinct issuer and approver principal IDs;
    - a bounded reason.
  - **Versions.**
    - The first issue is version 1, class `initial`.
    - Each later issue verifies the previous package against its pin and adds exactly one.
    - The command computes the version; the caller never supplies it.
  - **Inventory.** Startup and on-demand inventories compare each processor's loaded and on-disk
    adaptation digests with the issued digest. Every expected processor, and every mismatch, is
    kept.
  - **Limits.** Principal IDs are claims, not authenticated approval. The best inventory result is
    `ClaimsMatchUnverified`: integrity evidence, not deployment attestation or certification.
- **OA-ADAPT-004** `oa-adapt issue --ca-preset` accepts a bounded versioned CA preset only after the shared
  `oa-ca` parser validates its exact facility identity, schema, geometry and numeric bounds. It issues manifest
  schema v3 with strict component identities and byte length/SHA-256 for both the snapshot and preset; v1/v2
  encodings and package component sets remain unchanged. Issuance returns its digest only after read-back
  verifies the exact preset body, component set, manifest pin and facility. Digests establish byte integrity,
  not issuer authentication or operational approval.

### Synthetic performance verification and certification evidence (oa-certification)

- **OA-CERT-001** The synthetic PVER target catalog is a separate, versioned, bounded adaptation-data component issued in a G2 v4 package. The canonical manifest binds its exact length and SHA-256 digest; normal PVER and certification verify that package and refuse a missing or damaged catalog without falling back to an embedded copy. `FULL` covers all six catalog targets; `ABBREVIATED` covers exactly its declared three-target subset. The catalog records target IDs, positions, velocities and tolerances and is bound into the evidence record with the verified G2 adaptation snapshot digest and issued adaptation version. These targets and runs are synthetic development evidence, not recorded, live or authority-provided data.
- **OA-CERT-002** PVER feeds the fixed catalog targets through the production `oa-track` tracker and compares emitted output positions and east/north velocities with each target's expected values at the final report time (OA-CERT-012). Residuals and tolerances are each rounded to the nearest micrometre (or micrometre per second) and the same integer values drive both threshold decisions and recorded evidence. Every required target must emit a comparable row within its catalog tolerances. Tracker refusals, velocity gates, capacity refusals, unrepresentable rows, output overflow, missing rows or tolerance failures fail PVER; a partial or lossy run cannot pass.
- **OA-CERT-003** A separately supplied, bounded, versioned expected processor roster carries each expected software artifact SHA-256 and expected adaptation snapshot SHA-256; its exact input bytes are hashed and retained in the certification event. Observations are read from a distinct bounded input and use `oa-build-info` for local artifact hashing and successful `oa-adapt` G2 package verification against a separate manifest pin. Missing, refused and invalid values carry an explicit state and no digest; they are never replaced by a zero digest. These local observations are not authenticated processor identity, loaded-image attestation or deployment proof.
- **OA-CERT-004** A decision is `certified` only when the actual full or abbreviated PVER passed and the complete expected processor inventory has present, matching software and adaptation digests. An omitted responding processor is recorded with explicit missing evidence and forces `not_certified`. `certified_with_exceptions` has the same prerequisites and requires nonempty exception text. Any failed PVER, missing/refused/invalid evidence or processor digest mismatch produces `not_certified`, regardless of exception text. Principal IDs and UTC timestamps are caller-supplied claims; this workflow does not authenticate, qualify or authorize a technician and does not claim operational certification.
- **OA-CERT-005** The certification evidence event is appended to the verified hash-chain audit log before success is returned. It records the caller principal and UTC timestamp claims, service, PVER mode/result, catalog and G2 binding digests, the expected roster and separately observed processor ID list (including multiplicity), each processor's expected and observed digests with evidence states, recomputed missing/duplicate/unexpected findings, outcome and exception text. Append revalidation derives those findings from the preserved roster, observed IDs and evidence; a disagreement or failed append prevents a success result.
- **OA-CERT-006** The text certification report is generated only from certification events read through audit-chain verification against the caller's expected checkpoint. The report re-derives the outcome (OA-CERT-015) and retains the principal/time claim, service, PVER scope, catalog/G2 identities, processor digests and exception text; it does not upgrade claims to authenticated or operational certification.
- **OA-CERT-007** Artifact digest requests accept only byte caps in `1..=512 MiB`; the cap is checked before guarded file access, and hashing is refused if the opened regular-file descriptor changes identity, length, or timestamps during the bounded read. This is a local byte observation, not loaded-image attestation.
- **OA-CERT-008** Certification input counts, expected roster rows, observation rows, registry rows, and file sizes are preflighted against fixed limits before processor paths are examined. The separately supplied expected roster, never the observed rows, defines the processor denominator. Missing, duplicate, or unexpected observations remain explicit and prevent a certified result. The versioned local principal registry must contain one unique `configure` claim for the supplied principal; the exact registry digest and role claim are recorded. The registry is caller-provided policy data, not authentication, identity proof, or an external authorization service.
- **OA-CERT-009** Every PVER record binds the fixed tracker configuration, runner build claim, locally observed runner artifact digest, and each target's output time, residual, tolerance, and pass/failure state. The profile binding is present only when the runner artifact is present. These bindings identify the reported local run; they do not prove remote deployment or runtime identity.
- **OA-CERT-010** The `certify` command reports a committed outcome only after the append-only audit shell returns its receipt following file and directory sync. All three outcomes are audited; a failed append emits no committed result. The principal, timestamp, registry, and processor inputs remain caller-supplied claims.
- **OA-CERT-011** After the record is appended, `certify` exits 0 only for Certified, 2 for
  CertifiedWithExceptions and 3 for NotCertified; a refused request exits 1 and appends nothing.
  `techops-status` prints every poll and exits 0 only when every poll ends verified, otherwise 3,
  naming the first unverified status.
- **OA-CERT-012** A PVER target passes only if the tracker emitted its row at the final report time and
  on at least the number of updates the confirmation rule allows (11 of 12 for M = 2); otherwise the
  target is missing output and fails.
- **OA-CERT-013** A PVER catalog tolerance above 1,500 m in position or 35 m/s in velocity is refused.
- **OA-CERT-014** A PVER source whose adaptation package fails verification, or has no valid catalog,
  is recorded as NotCertified with catalog version `pver-not-run` and the catalog digest absent. An
  all-zero catalog digest is accepted only in such a record.
- **OA-CERT-015** The report decoder re-derives the outcome from the decoded record and refuses a
  record whose stored outcome, PVER result or target counts disagree with it. Records of schemas 1 to
  4, which cannot be re-derived, decode with `outcome_rederived=false`.

### Route conversion (oa-airspace)

- **OA-RTE-001** A route fix is resolved by its complete stable identity, and a direct connector exists only when an explicit direct step is supplied; otherwise a fix remains an isolated anchor.
- **OA-RTE-002** Duplicate exact fix identities are reported as ambiguous and refuse the route; lookup order never hides a duplicate.
- **OA-RTE-003** Airway expansion follows only a contiguous sequence of legs from the exact entry to exit, in the coded order or against it, retains MEA data, and refuses a gap (airway discontinued or signal gap) and any leg whose altitudes are not known the way it is flown. A dogleg flag is a turn point and no gap. Against the coded order a MEA or GPS MEA with no direction holds both ways and a directional MEA holds the other way only through its opposite value; a directional GPS MEA, which the model holds no opposite of, is not known the other way and refuses. Decided by Connor 14 Dec 2026.
- **OA-RTE-004** CIFP procedure routes preserve exact point and transition identity and their published altitude, speed and turn constraints; every path terminator of the CIFP is converted as OA-RTE-015 says and a code the model does not hold is refused; an altitude description the model does not decode, or altitudes that do not fit their description, are carried as unverified and never read as a constraint.
- **OA-RTE-005** Malformed model columns, exhausted work limits and invalid route-step counts are refused atomically with no partial converted route and with bounded refusal accounting.
- **OA-RTE-010** The normalized route instruction parser preserves full fix identity and refuses labels or numeric fields that exceed their declared bounds rather than truncating them.
- **OA-RTE-011** Parser refusals account for admitted, refused and unexamined instruction suffixes; an overlong input whose instruction count is unknown is reported as such, and step limits are explicit.
- **OA-RTE-012** The route command converts a supplied model snapshot and binds the report to the exact snapshot and instruction bytes with their SHA-256 hashes.
- **OA-RTE-013** The route command refuses a sealed snapshot path before conversion output is written.
- **OA-RTE-014** A SID or STAR named in a filed route is expanded from the CIFP's own routes of that procedure at the departure or destination airport, and nothing else (ours, from the CIFP's route types; ARINC 424 section 5.7 gives the route types and they are read here as the CIFP of 29 October 2026 uses them). A SID is its runway transition when the departure runway is known, its common route, then the enroute transition the next filed element names; a STAR is the enroute transition the previous filed element names, its common route, then its runway transition when the arrival runway is known. The element names a transition by its identifier; failing that, a fix that the procedure's enroute transitions pass joins or leaves the transition at that fix, and is taken only when every transition that passes it gives the same fixes from it (to it, for a SID); a fix that the common route passes does the same on the common route. An element that is a fix of none of the procedure's routes is no part of the procedure and is filed as any fix is. With the runway not known the runway transition is left out and the route says so (`procedure_notes`). A procedure of the airport with the filed name but another revision (the name without its one or two digits the same, the digits not) is refused as an unsupported procedure naming it, never mapped to the revision the cycle holds; a name no procedure of the airport shares is dropped as before; a procedure whose routes are not uniquely resolved (two common routes, two transitions of one name, transitions that differ from the fix) is refused. A filed first or last fix that ends several procedures is that fix and no procedure is chosen among them. The route reference snapshot holds every SID and STAR of the CIFP cycle it is built from, so the snapshot's digest, which the adaptation digest of a log header carries, covers the procedure set and a log is refused under another.
- **OA-RTE-015** A CIFP leg becomes a point of a converted route only where it ends at a fix of the data, and none is made for a leg that does not (ours; ARINC 424 section 5.21 names the path terminators): IF, TF, DF, CF, AF, RF, HA, HF, HM, PI, FA, FC, FD and FM keep their fix as a point with the terminator marked; CA, CD, CI, CR, VA, VD, VI, VM and VR (a heading, a course, a vector or an intercept to an altitude, a distance or a radial) make no point and the route has no position for them. Only a TF or DF leg whose point before it is the end of a leg that has a position is joined to that point; every other point, and the first point after a leg that ends at no position (a vector, FA, FC, FD, FM or a hold to manual termination, HM), is not joined (`connected` zero), which a trajectory reads as a vectors gap. A leg that names the point the route is already at (the common route's first fix after a transition's last, a hold or a manual leg at the fix just reached) adds no second point. The course, distance or time and arc centre of a leg stay in the model and are not read.
- **OA-RTE-016** A point of a converted route that follows an open or vector procedure leg is marked so, apart from a point that is unjoined for any other reason (ours; ARINC 424 section 5.21 names the path terminators): where the legs before a point end open (FA, FC, FD, FM and HM end at a fix but start the next leg nowhere) or make no point (CA, CD, CI, CR, VA, VD, VI, VM and VR), the point's `connected` value is 2 (`CONNECTED_AFTER_VECTORS`), whatever its own leg kind and also when the open leg ended an earlier procedure of the route. A point after no such leg is 1 when a TF or DF joins it to a point with a position and 0 otherwise (a route's first point, IF, CF, AF, RF, HA, HF, PI, or the point a STAR is joined at). The value 2 is unjoined for the trajectory (a vectors gap) and changes no other column; route conformance reads it as OA-FLT-085 says.

### Demo scenario and browser demo (oa-demo-scenario, oa-demo-engine)

- **OA-DEMO-002** The browser engine accepts every i32 pointer coordinate without arithmetic
  overflow. A point outside the target pick radius produces a normal miss and no selection;
  valid target picking retains its existing nearest-target semantics.
- **OA-DEMO-003** The demo's normal-push hour raises no conflict alert. Its rendered data blocks,
  labels and map text do not overlap, and the overlap check finds the overlaps planted in a test
  fixture. The terminal map hides inner fix names and keeps the published final approach fixes.

- **OA-DEMO-004** The demo's pilot entries are `HEADING n`, `SPEED n` and `RESUME`
  (`oa_display::console::parse_demo`), OpenATCA words with no ERAM row. `HEADING` takes one to three digits from 1 to
  360 and stores 360 as 0; `SPEED` takes one to three digits from 100 to 500 knots; `RESUME` takes no argument. A sign,
  a decimal point, a letter, a second field, a value out of range or a lower-case word is refused with the text
  `HEADING requires 1 to 360 degrees`, `SPEED requires 100 to 500 knots`, `RESUME takes no argument` or, for a lower-case
  word, `unknown or malformed console action`. The console reads all three words only for the simulated pilot of a
  training session (OA-TRN-012); a live session refuses each with `TRAINING ENTRY IN A LIVE SESSION` and its word, and
  none has a form on the wire.
  - **Tests.** `crates/oa-display/src/core/console.rs`.
- **OA-DEMO-005** The traffic the web demo ships is the public cut of the pinned adsb.lol hour and nothing FAA-derived
  (`validation/demo-cut/`). `.github/scripts/demo_cut.py` makes it from the unpacked hour with the same bytes every run:
  airborne reports at or above 9,000 ft inside 80 NM of 39.40 N, 104.90 W, with a ground speed and a track, of aircraft
  whose most common callsign is an airline callsign, 128 slots with a slot rested 120 s between aircraft, and a count of
  the aircraft the callsign rule hides. The asset carries the ODbL line, its pinned SHA-256 and the hash of its source
  hour; the loader refuses any other bytes, a header that does not match its counts, rows out of time order, a slot past
  128 or a row under the stated floor. The cut holds no FAA data; the sector and the flight plans are a separate asset
  (OA-DEMO-012).
  - **Tests.** `crates/oa-demo-engine/src/shell/cut.rs` and `.github/scripts/test_demo_cut.py`.
- **OA-DEMO-006** The demo engine takes up to 128 aircraft at once, reports of any cadence, a caller's base map and a
  conflict alert volume of its own. A recorded demo scans every second, shows each aircraft's real address and callsign,
  and gives a slot that a later aircraft takes a new generation and flight key. Its alert volume (5 NM, 1,000 ft, 60 s
  look-ahead for the recorded demo, 3 NM and 60 s for the ORD push), the altitude floor and the nets that are off are
  named on screen, and the engine refuses what would make a line untrue: a report below the stated floor, a callsign that
  is not an airline callsign, a non-whole or out-of-range alert setting (1 to 53 NM, 200 to 50,000 ft, 1 to 240 s), an
  address live in two slots at once, a slot taken by a new aircraft within the tracker's 90 s drop time, a report before
  its slot's first identity, and more than four aircraft per slot. The ORD push is unchanged: its frames at seven times of
  the hour keep one pinned digest (first taken on the engine before the generalisation, 97e148f). A recorded setting without
  an identity table, a slot outside the limit, a limit of zero or over 128 (60 for the ORD push), a volume that is not
  positive or a scan interval other than the setting's own is refused with its own text.
  - **Tests.** `crates/oa-demo-engine/src/core/mod.rs`.
- **OA-DEMO-007** The words of the console's entry grammar that need no console state (`NEXT`, `QUIT`, `UNDO`, `ENTER`,
  `SELECT`, `ACTOR`, the flight-data entries, the controller tools, `CA_SUPPRESS` and `CA_RESTORE`) are read by one
  function in `oa-display`, used by the operated console and the browser demo, with the console's own refusal texts.
  A demo line is at most 128 printable ASCII bytes.
  - **Tests.** `crates/oa-display/src/core/console.rs`, and the console's own tests in
    `tools/oa-regional-session/src/operator.rs`, which are unchanged.
- **OA-DEMO-008** A simulated pilot flies an aircraft the controller has cleared (`crates/oa-pilot-sim`). `HEADING`, `SPEED`,
  `ASSIGNED` and `RESUME` on a selected aircraft take it off its recording and are acted on 5 s after the entry, in
  the order given, with a text readback (`DAL530 DESCENDING 11000`, `DAL530 LEVEL 11000`, `DAL530 SPEED 160 MINIMUM`).
  The turn is the rate of a 25 degree bank at the ground speed, at most 3 degrees a second, the shorter way. A climb
  is 2,000 ft/min below FL240 and 1,500 from FL240; a descent is 1,500 ft/min and 1,000 in the last 1,000 ft; within
  100 ft of the assigned altitude the aircraft is placed on it and levels, and it never passes it. Speed changes by
  1 kt a second to a value between 160 and 340 kt (250 kt below 10,000 ft) and a value outside is flown at the limit
  and read back as `MINIMUM` or `MAXIMUM`; the speed the aircraft then flies is the one read back, also after it
  climbs through 10,000 ft. Until its first clearance takes effect, for at most 5 s, the aircraft
  keeps its recorded vertical rate, and then flies level; an aircraft that starts outside the sector's altitudes
  stops its coast where it is and is not moved to the floor or ceiling. A position the geodesic refuses is read back
  once as `UNABLE`, the aircraft is put back inside the valid range and flies on along its heading. An altitude outside the sector, a waiting fifth clearance
  or an entry with no aircraft selected is refused by name and leaves the aircraft on its recording. The simulated
  flight replaces the aircraft's recorded reports, ends when the slot takes its next aircraft, and is the same on every
  host: only `+ - * /` and the geodesic of `oa-geo` are used. Every number is listed with its source or the words
  "demo assumption" (`PARAMETERS`). The model has no wind and no type performance.
  - **Tests.** `crates/oa-pilot-sim/tests/model.rs` and `crates/oa-demo-engine/src/core/mod.rs`.
- **OA-DEMO-009** The demo has three scripted scenarios and free play, each a session that steps the engine one second
  at a time and keeps every entry in a log that replays to the same frames (`oa_demo_engine::Session`, `InputLog`). A scenario starts 3 minutes before its first event and ends 2 minutes
  after its last. Its times are measured on the committed cut: the product's own conflict alert opens DAL530 and UAL1305
  for good at 1,178 s, and with `SELECT A43B91` at 1,181 s and `ASSIGNED 11000` at
  1,184 s it ends at 1,193 s, within the 5 s response delay and the 5 s hysteresis of the entry, and does not return. In
  the handoff WEST holds UAL499 and offers it at 750 s; `HO_ACCEPT WEST` makes it this position's, drawn owned (white,
  full block) where a flight held by a neighbour is drawn not owned (green, limited block); `HO_OFFER EAST` at 1,830 s is
  taken by EAST 10 s later and the response line says so. `HO_OFFER` and `HO_ACCEPT` with `WEST`, `EAST`, `NORTH` or
  `SOUTH` are the demo's handoff words (with a number they are the console's own); an accept with no offer from that unit,
  an offer of a flight this position does not hold (only a flight a handoff has given to this position is held, so a
  flight with no ownership entry cannot be offered) and a second offer are refused by name; `HO_OFFER` or `HO_ACCEPT`
  with a unit that is neither a number nor one of the four names is refused as `HANDOFF UNIT MUST BE WEST, EAST, NORTH OR
  SOUTH`. The last two response lines stay on the screen, so a neighbour's acceptance does not hide a pilot's readback
  of the same second. A log holds at most 4,096 entries of at most 96 printable characters that the entry line can
  type (at most 438,292 bytes), and a longer log or a log with another character is refused before it is replayed. With `ASSIGNED 10000` at 1,555 s UAL2050 levels
  on 10,000 ft at 1,584 s and never passes it, and UAL1604 raises the scenario's second alert at 1,618 s. A flight no
  handoff has touched has no owner and is drawn as before; a frame with no ownership entry is the frame `build_traffic`
  draws. The alert volume of the demo setting (5 NM, 1,000 ft, 60 s) is measured and reported: 204 alert
  records in the hour, an alert open in 2,978 of its 3,600 s, at most 10 open at once, and 25, 134 and 25 records in the
  three windows (21, 134 and 23 with the reference entries). The 60 s look-ahead is chosen by measurement and not from an FAA
  value, none being public that was found: against 120 s it takes the alerts of the hour from 401 to 204, those on pairs
  that never lost separation from 233 to 76 and those that close within 10 s from 117 to 51, with the same 16 missed real
  conflicts and the same median warning of 21 s (table printed by `crates/oa-demo-engine/tests/look_ahead.rs`).
  The browser build drives the same session: free play and the three scenarios by one page choice, keys typed into
  the entry line (logged when Enter enters the line, in capitals), a click that selects the aircraft under it as a
  logged `SELECT address` entry (a click on nothing logs nothing and text already typed stays in the line), and the
  scope as opaque RGBA. A log replays to the same frame digests natively (`crates/oa-demo-engine/tests/web_replay.rs`) and in the wasm module
  (`tools/oa-web-demo`), which CI compares for each page choice; a session typed key by key logs the bytes of the
  reference controller's log. Range and view keys are not in the log. The shell takes no pointer from the page.
  - **Tests.** `crates/oa-demo-engine/tests/web.rs`, `crates/oa-demo-engine/tests/web_replay.rs`,
    `tools/oa-web-demo/check_parity.mjs` (CI),
    `crates/oa-demo-engine/tests/scenarios.rs`, `crates/oa-demo-engine/src/core/script.rs`,
    `crates/oa-demo-engine/src/core/handoff.rs`, `crates/oa-display/src/core/console.rs` and
    `crates/oa-display/tests/workstation.rs`.
- **OA-DEMO-010** The web demo's download, memory and time budgets of `docs/design/WEB_DEMO.md` (g) hold in CI on
  every build: the gzip size (level 9) of the shipped files is at most 4,000,000 bytes in all, 2,500,000 for the wasm
  module (the traffic cut is inside it) and 50,000 for the page files; in a headless browser playing the three
  scenarios with the reference controller typing, and 300 s of free play, the wasm linear memory is at most 64,000,000
  bytes (hard cap 128,000,000), the tick (one second of session time) is at most 8 ms and the frame (draw and paint)
  at most 16 ms at the 95th percentile, and the longest of a key, Enter or click to its redrawn scope is at most
  100 ms. Megabytes are decimal. A limit that is missed fails the run and is reported, not loosened; a figure that
  was not measured fails.
  - **Tests.** `tools/test_web_demo_checks.py` (the limits, their boundaries and the percentile),
    `tools/oa-web-demo/ci/measure.js` and `tools/check_web_demo_budgets.py` (CI).
- **OA-DEMO-011** The web demo is static files that name nothing outside themselves: `index.html`, `demo.js`,
  `api.js`, `slides.js`, `demo.css`, the four B612 fonts as woff2 with their licence text (`fonts/`) and `demo.wasm`;
  one script, one style sheet, a content policy of `default-src 'none'` that allows only the page's own fonts, no
  outside address, no image, frame or form, no cookie, no storage but the one flag `openatca-demo-intro-v1` (that the
  opening slides were shown, set by `demo.js` alone), and one network call, the fetch of the wasm module at load. CI refuses any other file and any other call. The page shows the banner `OPENATCA R-SIDE PROTOTYPE -
  NOT ERAM`, the line "Airline traffic at 9,000 ft and above, from public ADS-B" and the cut's ODbL line.
  - **Tests.** `tools/test_web_demo_checks.py`, `tools/oa-web-demo/ci/test_slides.mjs` and `tools/check_web_demo_budgets.py` (CI).
- **OA-DEMO-012** The web demo's sector and flight plans are a second pinned asset, `validation/demo-cut/denver-sector-1.oads`,
  made by `.github/scripts/demo_sector.py` (standard library only, the same bytes every run) from the FAA NASR cycle of
  29 Oct 2026, the pinned adsb.lol hour and the traffic cut. The sector is our own: twelve real NASR waypoints, one per
  30 degrees of bearing from the circle centre, joined by straight lines, each inside the cut's circle and the whole ring
  inside the Denver Center (ZDV) boundary of `ARB_SEG`, from 9,000 ft to FL450. The sector has four positions, LOW and HIGH (split at FL240) each north-west or south-east of a line between two of its corner fixes, and the
  page chooses one; aircraft of the position's ring and band have the full block and the others the limited one. The screen carries the line `OUR OWN SECTOR,
  NOT AN FAA SECTOR` once, and the neighbours of the handoff words are named WEST and EAST. The scope draws only the sector
  ring, the high (J and Q) airway segments inside it with their names, the fixes those airways and the plans use inside it,
  the VORs, the towered airports and the two neighbour names. Every aircraft of the cut has one plan, synthetic and marked:
  a published preferred route (PFR) or coded departure route (CDR) when one end of the flight was seen inside the hour (the
  first or last report on or within 2,000 ft of an airport and 5 NM from it) and the route fits the recorded track inside the
  circle (at least 90 percent of the reports within 7 NM of the route and 45 degrees of its direction, reports within 30 NM of a
  seen end left out) and the routes that fit equally well agree on the end that was not seen; otherwise a direct route made
  from the recorded track, with the seen end if any. The plan reaches the product's flight table through its own operations
  (address, identity, filed altitude) as each flight registers, the route text and mark are held beside it, and a selected
  aircraft's flight data (callsign, departure, arrival, type, filed level, address, route, how the plan was made) is read from
  the table and drawn in an opaque readout; the response to `SELECT` is unchanged. The aircraft type is the standing data's where it has one, else blank (UK-011); the route ends come from the seen airports, the standing data's callsign leg, or the route. The
  loader refuses other bytes, a sector made for another cut, plans out of address order and bytes left over, and no text
  on the screen calls a plan filed. The three scenarios and free play keep their alert times.
  - **Tests.** `crates/oa-demo-engine/tests/sector.rs`, `crates/oa-demo-engine/tests/scenarios.rs`,
    `crates/oa-demo-engine/tests/web.rs` and `.github/scripts/test_demo_sector.py`.
- **OA-DEMO-013** The demo's four positions (LOW NW, LOW SE, HIGH NW and HIGH SE, units 1 to 4) are signed in to and relieved
  with the operated console's own code and words (`crates/oa-relief`, which `oa-regional-session` reads too): `SIGNIN unit
  NAME`, `SIGNOUT unit`, `RELIEF unit NAME`, `BRIEF unit page`, `ACCEPT RELIEF unit NAME` and `CANCEL RELIEF unit`. The
  demo's own roster is ALPHA, BRAVO, CHARLIE and DELTA, and ALPHA holds the position worked at the start. The plan of every
  entry is the console's: a position has one holder and a controller holds one position, a relief changes hands only on the
  accept of the controller offered, a withdrawn, refused or timed-out (300 s of session time) relief changes nothing, and a
  refusal says why in the console's text. The briefing (`RELIEF` shows its pages, `BRIEF` reads them) is the console's, JO
  7210.3EE 2-2-4c.1, built from the engine at the last tick: the four positions' holders with their names, the aircraft the
  position owns and the handoffs to it, the conflict alerts open, the equipment (the recorded hour), that terrain alerts are
  not running, and each net that is off with its reason. The demo works one position, so only its relief can be briefed.
  There is no audit chain in the browser: a line ends `ENTRY n` where the console's ends `AUDIT n`. Each entry is in the input
  log and the log replays to the same frames. The console's behaviour is unchanged: its own tests, and its sign-in and
  briefing texts, pass through the same code.
  - **Tests.** `crates/oa-relief/src/core/signin.rs`, `crates/oa-relief/src/core/brief.rs`, `crates/oa-relief/src/core/text.rs`,
    `crates/oa-relief/src/shell/registry.rs`, `crates/oa-demo-engine/src/core/desk.rs`, `crates/oa-demo-engine/src/shell/desk_tests.rs`
    and `crates/oa-demo-engine/src/core/mod.rs`; the console's `tools/oa-regional-session/tests/operator_signin.rs` is unchanged.
- **OA-DEMO-014** The status block of the recorded demo says, for every function, whether it runs and, when it does not, why.
  It runs the conflict alert (its setting), the terrain warning (that its altitudes are pressure altitudes with no altimeter
  setting, that its clearance is a development value) and sign-in and relief (who is signed in at the position worked, or the
  relief offered while one is). It shows OFF with the reason for the final monitor (the finals of KDEN are below the 9,000 ft floor
  of the traffic; over the recorded hour no aircraft of the cut is on one), route conformance and the area nets, and for terrain warning
  in a build that carries no terrain. A net is never drawn as running when it does not run. The seven rows of the block, the rows of
  the console band under the scope and the text of the header band meet none of the map, the labels and the traffic, and none meets
  another: the header and console bands are opaque and above the map, and the rows are spaced by the height of their text; the
  terrain row ends before the readout of the selected aircraft. The ORD preview's three lines are unchanged and keep their pinned frame digest.
  - **Tests.** `crates/oa-demo-engine/src/core/mod.rs` and `crates/oa-demo-engine/src/shell/desk_tests.rs`.
- **OA-DEMO-015** The web demo's page offers a problem report: the key `?` or a button opens a box for a note, and saving
  downloads one file holding the replayable input log (hex), the note, the SHA-256 of the demo module, the scenario code,
  title and position, and the recorded time. Nothing is sent anywhere and the box says so. A report saved by the page
  replays, natively and in the browser module, to the same frame digests as the live session, every second.
  - **Tests.** `crates/oa-demo-engine/tests/web_replay.rs`, `crates/oa-demo-engine/tests/drills.rs`,
    `tools/oa-web-demo/check_parity.mjs` and `tools/check_web_demo_parity.py` (CI).
- **OA-DEMO-016** The web demo has three failure drills a controller switches on and off from a menu, each logged in the
  input log (its own entry kind) so a report replays them. Loss of the surveillance feed shows the product's feed notice
  (`FEED TRACK SLOW` from 2 s, `LOST` from 5 s, and `PICTURE FROZEN` from 5 s, each with the age, or the no-message text
  when no report has been taken). Tracker failure shows the product's raw-position step-down (`TRACKING FAILED - RAW POSITIONS ONLY`, the
  age of the newest report, symbol-only blocks, reports older than 3 s left out, the nets unavailable) and the tracks
  return after 10 healthy frames. Conflict alert unavailable shows `CA UNAVAILABLE - REPORT TO TECHNICIAN, 0 ALERTS`, lists no
  pair and draws no alert tag until the next scan after the drill ends. The texts are the product's and no text is invented. A
  session without a drill keeps its frame digests.
  - **Tests.** `crates/oa-demo-engine/tests/drills.rs`, `crates/oa-demo-engine/src/core/script.rs` and
    `tools/check_web_demo_parity.py` (CI).
- **OA-DEMO-017** The web demo has a guide layer, off by default, toggled by the `G` key and a button. It is an HTML and CSS
  overlay in the page, not drawn into the engine frame, so no frame digest changes. It labels the status block, the alert
  list, the entry line, a data block's rows, a limited block, the leader line, the history dots, the sector ring, the
  neighbour half, the handoff points, fixes and airways, in short plain words that do not imply FAA training or
  approval. Positions come from the engine through `ws_guide`.
  - **Tests.** `crates/oa-demo-engine/tests/drills.rs` (with `tests/data/guide-*.txt`) and `tools/test_web_demo_checks.py`.
- **OA-DEMO-018** The recorded demo runs the product's terrain warning (`oa-msaw`, unchanged) on the tracks of every scan, with
  floors from a baked terrain asset, and shows what it finds. The asset (OADT1, `validation/demo-cut/denver-terrain-1.oadt`,
  built by `.github/scripts/demo_terrain.py`) is the highest ground of each 15 arc-second cell over the Denver circle from twelve
  USGS 3DEP 1 arc-second tiles, in steps of 64 ft rounded up (a floor is never below the data), and the 346 obstacles of the FAA
  Digital Obstacle File of Colorado (cycle of 27 Sep 2026) at 8,000 ft and above. Its SHA-256 is pinned in `validation/demo-cut/PIN`
  and the page refuses other bytes. A point looks at every cell its radius touches and every obstacle in that box; a point whose radius
  leaves the grid has no coverage and is listed as skipped. The terminal area of each airport of the sector asset is the console's
  development area (5 NM, 3,000 ft above the airport, 200 ft clearance); there are no runway corridors and no minimum vectoring
  altitudes, so those floors are none. The altitudes are pressure altitudes: the day has no altimeter setting, so a track below FL180 is
  lowered by 300 ft and flagged `QNH MISSING`, as the console does without a METAR. The clearances are the development values of
  `tools/oa-msaw/testdata/dev.cfg` and not FAA values. A track more than 12,000 ft above the highest floor of the grid is not given to
  the cycle: a descent of the look-ahead cannot bring it to a floor. An open alert puts `LA` on the aircraft's block, the briefing says
  `TERRAIN ALERTS OPEN n`, and the status row says what runs. No terrain alert list is drawn. Over the recorded hour the warning
  raises seven cautions and no warning; none is shown as a violation of an FAA rule.
  - **Tests.** `crates/oa-demo-engine/src/core/terrain.rs`, `crates/oa-demo-engine/src/shell/desk_tests.rs`,
    `crates/oa-demo-engine/tests/web.rs`, `crates/oa-demo-engine/tests/web_replay.rs` and `.github/scripts/test_demo_terrain.py`.

### Traceability (oa-trace)

- **OA-DEMO-019** An entry of the recorded demo may name the aircraft it is about, by callsign or by the three-character
  computer ID shown in its data block (`oa_display::traffic::cid_of`), last: `QZ 110 UAL2064` (the assigned altitude in
  hundreds of feet, 10 to 450), the product's `ASSIGNED 11000 UAL2064`, `HEADING 270 UAL2064`, `SPEED 250 UAL2064`,
  `RESUME UAL2064`, `HO_OFFER EAST UAL2064`, `HO EAST UAL2064` and `EAST UAL2064`. `SELECT` takes a callsign,
  an ID or the hexadecimal address the scenarios and logs keep. A flight identifier alone accepts a handoff offered to this
  position and otherwise selects, and `ACCEPT [flight]` accepts it. A callsign is read before an ID, and an ID that two
  drawn aircraft share is refused with the instruction to type the callsign. An entry that names its aircraft does not
  change the selection; an entry that does not name one is about the selected aircraft, as before, and every earlier
  form reads as it did. An identifier with no aircraft on the scope is refused by name.
  - **Sources.** `QZ`, the flight identifier last, and `<sector> <flight>`: TC-TN06/04 (Table 4 and the text near it) and the
    ERAM command forms of the vNAS emulation (community). The identifiers: callsign, CID, beacon code or trackball
    (TC-TN06/04). The product's words `ASSIGNED`, `HEADING`, `SPEED`, `RESUME`, `HO_OFFER` and `HO_ACCEPT` are the
    console's (`oa-display::console`), and `QZ`, `HO` and `ACCEPT` are the workstation's grammar (`oa-workstation`).
    Beacon-code entry is not in the demo.
  - **Tests.** `crates/oa-demo-engine/tests/select.rs` (`an_entry_can_name_the_aircraft_by_callsign_or_by_the_id_in_its_block`,
    `the_flight_alone_or_accept_takes_an_offered_handoff_and_a_unit_and_a_flight_gives_it`),
    `crates/oa-demo-engine/src/core/mod.rs` (`heading_speed_and_resume_reach_the_pilot_and_a_refused_entry_says_why`).
- **OA-DEMO-020** An entry that changes an aircraft (a clearance, or a handoff offer) is refused when this position does not own
  it, in the product's own refusal, `NOT OWNED BY THIS POSITION` (`oa-workstation::authorize`), with the reason and
  the next step: a handoff another unit has offered is to be accepted by entering the flight; one a unit holds is
  ours when it offers it and we accept; one the other position works is to be pointed out or handed off (the demo has no
  point-out entry, and says so). Ownership is the handoff table when a handoff has touched the aircraft, else the sector's
  ring and band as the blocks are drawn. The refused entry reaches no pilot, and `ACCEPTED` is said only to an entry that
  was taken; a selection says the aircraft, not `ACCEPTED`. An aircraft the sector holds by its ring and band can be
  handed off without a prior handoff to it. The level-off scenario is worked from LOW NW, which owns UAL2050.
  - **Sources.** The refusals `FLIGHT NOT OWNED BY THIS POSITION` and `NO HANDOFF TO THIS POSITION` are the workstation's
    (`crates/oa-workstation/src/lib.rs`, `authorize`); `SECTOR 19 HAS CONTROL` and `AC IN HANDOFF` are the legacy messages
    of TC-TN06/04 Table 5. The next-step words are ours.
  - **Tests.** `crates/oa-demo-engine/tests/select.rs` (`an_entry_on_an_aircraft_the_position_does_not_own_is_refused_with_the_reason_and_the_next_step`),
    `crates/oa-demo-engine/tests/scenarios.rs` (`a_handoff_entry_out_of_turn_is_refused_by_name`).
- **OA-DEMO-021** In a scenario the conflict alert banner lists its rows in the written order of OA-CA-074, most urgent
  first, like the product's list and like free play, and nothing more is marked on the scope for the scenario's pair. Starting a scenario sets the speed to 1x, and when the
  scenario is worked from another position than the page had, the page's panel states the change and the scope does not.
  - **Sources.** Ours, unsourced: the demo lists alerts as the product does (OA-CA-074); an earlier order that put the pair
    the instruction text names first was taken out on review. Next: confirm with controller play-tests.
  - **Tests.** `crates/oa-demo-engine/tests/scenario_view.rs` (`a_scenarios_banner_lists_the_most_urgent_first_like_the_product`),
    `tools/oa-web-demo/ci/test_entry.mjs`.
- **OA-DEMO-022** The recorded demo places the alert tag above a data block and the block's fourth row, the destination, with the
  block in the product's placement (`oa-display::block_places` rings), so neither is drawn over another block. Over 60
  frames at 20 s steps of the free-play replay at each of the four positions, pairs of overlapping blocks (rows and tag)
  and blocks covering another aircraft's symbol do not exceed the ceilings of the test: (82, 66), (40, 28), (16, 4) and
  (14, 9); the aircraft a neighbour offers are drawn before they are in the band, which is why position 1 is higher than with the placement alone. They were (113, 68), (95, 76), (69, 25) and (71, 23) before the tag and the row took room. What remains is
  the traffic around the airport, where the ring places run out.
  - **Sources.** Ours, unsourced: the product states no overlap figure for the demo; the audit that blocks stay on their aircraft is
    OA-REG-085 (`tools/oa-regional-session`, w2-54). Next: confirm with controller play-tests.
  - **Tests.** `crates/oa-demo-engine/tests/scenario_view.rs` (`the_blocks_of_each_position_overlap_no_more_than_the_ceiling`).
- **OA-DEMO-023** In free play the position has a job. Each second the demo carries every aircraft ahead 120 s by its tracker
  velocity and climb rate. An aircraft that is outside the position's ring and band now and inside it then is offered to the
  position by the simulated neighbour that holds it (the one on the side of the sector it comes from: WEST, EAST,
  NORTH or SOUTH), 120 s before the boundary at the latest, and is drawn in the product's offered state. Entering its flight
  alone, `ACCEPT`, or `HO_ACCEPT unit` accepts it. An aircraft the position owns that will be outside in 120 s is
  the controller's to hand off: `EAST UAL499` offers it, the answer states the delay, `OFFERED TO EAST. EAST TAKES IT IN
  10 S`, and the neighbour says `UAL499 HANDOFF ACCEPTED BY EAST` ten seconds later (`NEIGHBOUR_ACCEPT_MS`). An
  aircraft owned that reaches the boundary with no handoff stays owned, is not handed off for the controller, and is counted
  on the position line: `IN n  OUT n  LEFT UNHANDED n` (offers in, handoffs out, left with no handoff). The states and colours are the product's
  (OFFERED and ACCEPTED, OA-DSP-112). The product draws no late or handoff-needed indication, so the demo draws none.
  The handoff scenario scripts its own neighbours and the job is off in a scenario. Over the hour of free play, the offers in,
  handoffs out and aircraft left with no handoff are, at positions 1 to 4: with no controller (63, 0, 68), (88, 0, 70),
  (91, 0, 11) and (84, 0, 10); with a controller who accepts each offer and hands off each aircraft 120 s from leaving
  (63, 125, 1), (88, 101, 0), (91, 92, 2) and (84, 83, 1). An entry on a flight a handoff has touched resolves by
  callsign when its block is off the frame.
  - **Sources.** `HO_OFFER`, `HO_ACCEPT` and the offered and accepted states are the console's and OA-DSP-112's; the flight alone
    and `<sector> <flight>` forms are TC-TN06/04 section 3.2.2 (ERAM). The 120 s lookahead, the ten-second delay, the
    side rule for the neighbour and the position-line counts are the demo's own. Next: set the lookahead with controller play-tests.
  - **Tests.** `crates/oa-demo-engine/tests/scenario_view.rs` (`the_job_of_each_position_over_the_hour_is_offers_in_and_handoffs_out`),
    `crates/oa-demo-engine/tests/select.rs` (`the_flight_alone_or_accept_takes_an_offered_handoff_and_a_unit_and_a_flight_gives_it`),
    `crates/oa-demo-engine/tests/scenarios.rs` (`the_handoff_changes_the_ownership_drawn_and_says_so_on_the_response_line`).
- **OA-DEMO-024** Each scenario is completed by following its own instruction text: a click on the aircraft the text says to
  select, and the entries it says to enter, typed through the key path and sent. The conflict alert of the scenario's pair
  ends, the level-off entry is taken, and the handoff is accepted by EAST.
  - **Sources.** Ours, unsourced: a check that the instruction text and the engine agree.
  - **Tests.** `crates/oa-demo-engine/tests/scenario_view.rs` (`each_scenario_is_completed_by_following_its_own_instruction_text`).
- **OA-DEMO-025** While the module downloads and starts, the scope area of the web demo says how far it is, "Loading the demo,
  N of M KB" (kilobytes of the module's own bytes, counted as the body is read in pieces, then compiled from the bytes), with a
  bar and a plain line that the scope appears when the download is done. The panel controls are inert until the module is
  ready, and the first frame is drawn the moment it is.
  - **Sources.** Ours, unsourced. Next: tune the wording with visitors on slow connections.
  - **Tests.** `tools/test_web_demo_checks.py` (the panel, the waiting controls, the size written by the build) and `tools/oa-web-demo/ci/test_startup.mjs` (the loader, the progress line, the page in Chrome, the real module's first frame).
- **OA-DEMO-026** If anything in the demo's startup fails (the download, the server's answer, the browser's start of the module,
  a module that lacks a call the page makes, or an exception in setting up), the scope area says in plain words what failed,
  shows the error text in small type, and says to reload the page and, if it keeps happening, to report it through Feedback or
  by email; Feedback still opens. A load over 10 s says that it is still loading, on a slow connection, and goes on. A browser
  with scripts blocked is told that the demo needs JavaScript.
  - **Sources.** Ours, unsourced.
  - **Tests.** `tools/oa-web-demo/ci/test_startup.mjs` (a corrupt module, a 404, a module of another build, the slow notice, no scripts).
- **OA-DEMO-027** The build names `demo.wasm`, `api.js`, `slides.js`, `demo.js` and `demo.css` by a short hash of their content
  (`demo.3f2a91c0.wasm`), rewrites every reference between them and in `index.html` (which keeps its name, as do the fonts),
  and writes `manifest.json` with the logical and hashed names and the SHA-256 of each file, so that a page always loads the
  set it was built with and an old file need not be served. The same source gives the same names and bytes. The budget,
  static-set and parity checks find the files through the manifest, and a name that is not its content's hash, a file missing
  from the manifest or a reference left under a fixed name fails them.
  - **Sources.** Ours, unsourced.
  - **Tests.** `tools/test_web_demo_checks.py` (reading a built site, the stale reference, the hash, two builds), `tools/oa-web-demo/ci/test_startup.mjs` (the build's names and references, and that two builds are the same).
- **OA-DEMO-028** On a desktop window the panel of the web demo is a column of at most 300 px, and the scope area takes the
  rest of the width; the scope in it is as large as the area allows at the frame's square shape, beside its console
  (OA-DEMO-030), and is never stretched. One button at the top of the panel, or the backslash key, folds the panel to a thin
  rail that reads "Show panel", and back, and the scope redraws to the room it has. The choice holds for the page load only:
  the page stores nothing but the intro flag (OA-DEMO-011), so a reload opens the panel again. The backslash is on no other key of the demo and never reaches the entry line.
  - **Sources.** Ours, unsourced: Connor's play test of 9 Dec on a 1366 by 768 laptop, where the panel took over half the
    width and could not be made smaller. Next: a play test with a controller.
  - **Tests.** `tools/oa-web-demo/ci/test_layout.mjs` (the widths, the fold, that nothing is stored and a reload opens it, the backslash, the scope growing
    into the room a folded panel leaves on a narrow window, the square frame).
- **OA-DEMO-029** A "Full screen" button at the top of the console puts the scope area, the scope with its console, over the
  whole screen through the browser's Fullscreen API, and Esc leaves it as the browser does. Where the browser has no
  Fullscreen API the button is not shown. The button is never on the map.
  - **Sources.** Ours, unsourced: the same play test, where the scope was limited by the window's height and had no way to be
    larger.
  - **Tests.** `tools/oa-web-demo/ci/test_layout.mjs` (the button asks the scope area to go full screen; no button without the API).
- **OA-DEMO-030** The page shows the lines of the frame's console band in a console of its own, in the scope's monospace and
  colours at 16 px or more, growing with the window: the selected aircraft's flight data (four lines), the answer before the
  last, the answer to the last entry and the entry line, in that order from the top, the entry line last and clear of the
  screen's edges. Typed text shows as capitals with a cursor, and before any answer the answer line says, dimmed, to type an
  entry and press Enter. The console stands beside the scope in the width the square scope leaves, and goes under the scope
  when less than 300 px is left; on a phone it is under the scope. Its text is exactly the engine's, read through `ws_text`
  (kinds 3 to 6) each time the frame is drawn, and the frame's own console band is unchanged.
  - **Sources.** Ours, unsourced: the same play test, where the entry line was small text against the bottom edge of the
    screen. The frame's console band is drawn at the frame's scale, about 6 px high on a 1366 by 768 laptop.
  - **Tests.** `tools/oa-web-demo/ci/test_layout.mjs` (the size at 1366 and at 1920, the order of the lines, the edges, typed
    text, an answer and a selected aircraft's flight data from the engine, the console under the scope on a narrow window).
- **OA-DEMO-031** The text on the web demo's scope has five sizes, 100, 125, 150, 175 and 200 percent of the sizes the scope
  draws at 100, set by two buttons "A-" and "A+" beside the Full screen button and shown as a percentage. At each step the
  data blocks, the conflict alert text, the map names and the drill notices are drawn at the size the display crate's scaling
  gives (a data block at 10, 13, 15, 18 and 20 px), each size rounded to the nearest pixel and never below today's, with the
  line pitches and anchors following the size, and a click on a data block's text selects its aircraft at every size. The
  header band (the readout, the sector's labels, the status lines and the interaction status) scales to 125 percent and no
  further, with its rows where they are at 100 percent and a text that does not fit beside another on a line of its own. Above
  100 percent the conflict alert banner stands in the corner of the map area that covers the least of the sector's interior. The frame's console band keeps its size at every step, as the page's
  console shows its lines in large type of its own. Until a button is pressed the page chooses the smallest step at which a
  data block's cap height shows at 9 CSS px or more at the scope's shown width, and at most 200, on load and when full screen is
  entered or left only. A value that is not a step is refused, and so is a step whose layout does not fit the frame (the status
  rows and the conflict alert banner or list reaching one another, or the console band, or the header band leaving the map less
  than 420 px); the page skips a step the engine refuses. At 100 percent the frame is exactly the frame without the control.
  The size is page state: nothing is logged or stored (OA-DEMO-011).
  - **Sources.** Ours, unsourced: Connor's play test of 9 Dec; stands in for the R-side's own text size settings.
  - **Tests.** `crates/oa-demo-engine/tests/text_size.rs` (the sizes at each step, a click on a block at 200, the console band
    at 100 and 200, the refused steps, the way back to 100, the header rows apart), `crates/oa-display/tests/profile.rs` (the
    scaling), `tools/oa-web-demo/ci/test_layout.mjs` (the automatic size at 1366 by 650, the buttons and their ends, nothing stored).
- **OA-DEMO-032** In the web demo's page a click on a data block's altitude field or fourth line opens a flyout (OA-UI-031); a
  choice is written on the entry line and sent by Enter or by a second click on the same choice (OA-UI-032); Escape shuts the
  flyout, and a second Escape empties the line; Insert and End are taken by the entry line (OA-UI-029). The flyouts open at 1920
  by 1000 and at 1366 by 650 with the text size the page chooses.
  - **Sources.** Ours, unsourced: the page's keys, from the keys of OA-UI-029.
  - **Tests.** `tools/oa-web-demo/ci/test_pointing.mjs` (the keys; both flyouts, a choice, its send, Escape, Insert and End,
    at both window sizes) and, for the engine the page's keys reach, `crates/oa-demo-engine/tests/flyout.rs`
    (`a_click_on_the_fourth_line_opens_heading_speed_and_text_and_escape_or_a_click_off_shuts_it`,
    `overstrike_is_the_default_insert_toggles_it_and_the_cursor_moves_by_ctrl_arrows`).
  - **Holes.** None now: the Ctrl chords and the page's own cursor and insert label are in the page (OA-DEMO-033).
- **OA-DEMO-033** In the web demo's page the scope opens with the toolbar open (OA-UI-039; the page sets it at each start and
  nothing is logged), and a click on a control of it is entered as the line a keyboard would type (OA-UI-041). Ctrl+R puts
  the last line entered back on the entry line without sending it, and Ctrl with the left and right arrows moves the cursor
  (OA-UI-029, OA-UI-030); the browser does not reload on Ctrl+R, and no other Ctrl key is taken by the page. The page's entry
  line draws the caret where the engine's cursor is, and `INS` beside it in insert mode, and says which flyout is open. The
  About text names the toolbar, its typed entries, the chords, and that the default layout and touch entry are unknown
  (OA-UI-045). The toolbar answers a click in under 250 ms in the page, at 1920 by 1000 and at 1366 by 650.
  - **Sources.** Ours, unsourced: the page's keys follow the keys of OA-UI-029 and OA-UI-030.
  - **Tests.** `tools/oa-web-demo/ci/test_toolbar.mjs` (the chords, the caret and `INS`, the toolbar open and folded and a
    control pointed at in the page at both window sizes, the response time, the About text) and
    `crates/oa-demo-engine/tests/flyout.rs` for the engine the chords reach.

- **OA-TRC-001** oa-trace reads each `// REQ:` tag onto the next code item, past comments and
  other attributes.
  - **Fails** when a requirement has no test, proof or data run, or a tag names an unknown
    requirement.
  - **Proof.** A tag on a Kani harness counts as a proof and is listed apart from tests.
  - **Data run.** A tag on a test ignored with exactly `needs OPENATCA_DATA real data` is a data
    run. It is listed and counted on its own, never as a test run in CI.
  - **Never run.** A tag on a test that is ignored for any other reason, or disabled by a `cfg`
    that can never hold, gives no coverage and is listed.
- **OA-TRC-100** A `// REQ:` tag above `#[kani::proof]` (or an unwind bound and then the proof, in either
  order) is accepted as a proof harness and listed as one; a tag above an unwind bound with no proof is malformed.
- **OA-TRC-101** The matrix status of a requirement says only what was checked: "test linked" for a tagged
  test, "proof harness linked" for a tagged Kani harness, "test and proof harness linked" for both. It never
  says "verified" or "proved", and a harness whose body asserts false is still "proof harness linked".
- **OA-TRC-102** The last line of the text report says it is a traceability result (every requirement linked,
  ids unique, no test or proof run) and ends in `PASS` or `FAIL`.
- **OA-TRC-103** No source file under `crates/*/src` builds a float from text or bytes (`parse::<f64>`, `from_bits`,
  `from_le_bytes`, an untyped `parse` into a float and the `f32` forms) except where a per-line allowlist gives the
  reason the value cannot reach the program as NaN, infinity or an out-of-range number; an allowlist entry that
  matches no line is itself a failure.
- **OA-TRC-104** For Python source, `oa-trace` discovers only `test_*.py` modules and links a `# REQ:` tag directly above a
  Python `def test_*` as a test (not a proof), and reports malformed IDs and tags attached to non-test
  definitions.
- **OA-TRC-105** For Ada source (`.ads`, `.adb`), `oa-trace` links a `-- REQ:` tag directly above a package,
  procedure or function (comments, blank lines and `with`, `use` and `pragma` lines may sit between) as a
  test, not a proof, and reports malformed IDs and tags attached to anything else.
- **OA-TRC-200** `cargo run -p oa-trace` reads the class of every workspace member and passes a workspace
  whose crates are all classified and whose core code is clean (RULESET B7 to B9). Core code excludes
  top-level `src/bin/`, `src/main.rs` and test-only items.
- **OA-TRC-201** A member with no `[package.metadata.openatca] class`, or one other than `core`, `shell`, `split`
  or `unsplit`, fails the check and the failure names the crate.
- **OA-TRC-202** Core code (all of `src/` for a core crate, `src/core/` and `src/core.rs` for a split crate) may
  name from `std`, `core` and `alloc` only the modules RULESET B8 allows; any other (`fs`, `io`, `net`, `env`,
  `process`, `thread`, `sync`, `cell`, `os`, `path`, `std::time`, the hash-map family, `alloc::sync`) fails, each hit
  is reported as `file:line: token` with the allowed alternative, and `static mut`, `thread_local!`, the print
  and `dbg!` macros, `HashMap`, `HashSet` and `RandomState` fail. A path split over lines or inside a
  `use std::{..}` group is still found.
- **OA-TRC-203** Core code that names a path into a `shell` module (`crate::shell`, `super::shell`,
  `<crate>::shell`, or `shell` in a `use` group) fails.
- **OA-TRC-204** Comments (line, block, nested), string literals (plain and raw), and character literals are
  blanked before the scan, so a forbidden name inside them is not a hit; lifetimes are not mistaken for
  character literals; line numbers are kept.
- **OA-TRC-205** A core crate lists no shell or unsplit crate in any dependency table; core code names a
  workspace crate (under its own name or a rename) only if it is core, or by its `::core::` path if it is split.
- **OA-TRC-206** A split crate has `src/core` (or `core.rs`) and `src/shell` (or `shell.rs`), nothing else but
  `lib.rs`, `main.rs` and `bin/` in `src/`, and a `lib.rs` that declares exactly `mod core;` and `mod shell;`
  plus re-exports and attributes.
- **OA-TRC-207** Every `unsplit` crate is in the fixed list of twelve in `classcheck.rs`; the count is printed as
  migration debt; the allowlist file may hold only crates of that list that are still unsplit, so the debt
  only shrinks (RULESET B9).
- **OA-TRC-208** `oa-trace` reads the package name, class, every dependency table (including `[target.*]`, with
  `package` renames and `path`), `[lib]`/`[[bin]]` paths, a `build` key and the root `members` and `exclude`
  lists with its own small reader, without a dependency.
- **OA-TRC-209** `members` is read in either quote style across lines; zero members, an entry that is not a plain
  quoted path (a glob included) and a `crates/`, `tools/` or `validation/` directory with a Cargo.toml that is
  neither a member nor excluded all fail.
- **OA-TRC-210** An unreadable directory or file, a symlink under a scanned source tree, a core or split crate
  that scans no file, a custom `[lib]` or `[[bin]]` path, and a `build.rs` or `build` key in a core or split
  crate fail.
- **OA-TRC-211** `#[cfg(test)]`, `cfg(all(test, ..))` and an inner `#![cfg(test)]` strip an item only when an item
  keyword follows; on a field, variant, match arm, parameter or statement nothing is stripped, and
  `cfg(any(test, ..))` and `cfg(not(test))` strip nothing.
- **OA-TRC-212** In core code, a `use` that renames (`as`) or globs (`*`) a std, core, alloc or workspace-crate
  path, a bare `use std;` or `use <crate>;`, a leading `::` path, `extern crate`, `#[path]` and the macros
  `include!`, `include_str!`, `include_bytes!`, `env!`, `option_env!` and `file!` fail.
- **OA-TRC-213** In a split crate, a third module, a `crate::` path outside `crate::core::` and a `super::` that
  reaches the crate root fail from core code; `src/core.rs` is scanned like `src/core/`.
- **OA-TRC-214** No file is exempt by name; a test-only `mod x;` resolves the way rustc resolves it, together with
  the files below it; only the top-level `src/bin` and `src/main.rs` are skipped.
- **OA-TRC-215** A core crate depending on a shell or unsplit crate fails whichever dependency table, rename or
  path form declares it; a path dependency that is not a workspace member fails.
- **OA-TRC-216** The check passes on the real workspace, and the unsplit crates are exactly those still listed
  in the allowlist file.
- **OA-TRC-217** In core code the only `extern crate` is `extern crate alloc;`.
- **OA-TRC-218** In core code a float method `core` lacks fails, with the alternative named (`oa_ieee::x` for sqrt,
  floor, ceil, trunc and round; `oa_math::pow` for `powf`; `oa_math::x` for the rest; for `rem_euclid` and
  `div_euclid` the integer path form `i64::rem_euclid(a, b)` or `oa_math` for floats) and the note that a
  user-defined method of that name is disallowed too. Only the crate `oa-ieee` is exempt. See OA-TRC-221 for
  the list and the call forms.
- **OA-TRC-219** Every crate of class core except `oa-ieee` has `#![no_std]` or `#![cfg_attr(not(test), no_std)]`
  in `src/lib.rs` (RULESET B10).
- **OA-TRC-220** The public API of `oa-ieee` is exactly `pub fn` sqrt, floor, ceil, trunc and round: any other
  public item, module, re-export or macro, or a missing function, fails.
- **OA-TRC-221** The float list in `classcheck.rs` equals the set of `f32`/`f64` inherent methods absent from `core` on
  the pinned toolchain, derived from a `no_std` compile probe of std's documented methods. A listed name after
  `.` (called) or after `::` (whatever precedes it: `f64::sin`, `<f64>::sqrt`, `Self::sin`, `R::sin`, called or not)
  fails; `oa_ieee::x`, `oa_math::x` and `i64::rem_euclid(a, b)` pass.
- **OA-TRC-222** In core code `macro_rules!`, the `$` token, a raw identifier, `cfg!(target_..)`, `#[cfg(target_..)]`,
  `cfg_attr(target_..` (and `unix`, `windows`), a raw pointer type and `{:p}` in a string literal fail.
- **OA-TRC-223** The `src/lib.rs` of a core crate declares no module named `main` or `bin`, in any visibility, inline or
  in a file.
- **OA-TRC-224** A `#[cfg(test)] mod x;` inside an inline module skips nothing: the file is scanned.
- **OA-TRC-225** Every core-crate dependency, in any table, must resolve to a core workspace crate: `workspace = true`
  entries are resolved through the root `[workspace.dependencies]`, a `[lib] name` is the name source uses, and a
  dependency that cannot be resolved (an outside crate, a missing root entry) fails; a split crate may depend on
  shell crates but not on outside code.
- **OA-TRC-226** In split core code `self::super::` and any `super` after `self::` counts as `super`.
- **OA-TRC-227** The `no_std` attribute of a core crate is an inner attribute at the top of `src/lib.rs`, before any
  item and outside any module or cfg block; the failure says the crate "must have" it.
- **OA-TRC-228** Each public function of `oa-ieee` has the body `v.<same name>()` exactly.
- **OA-TRC-229** A workspace `exclude` entry that does not normalise fails.
- **OA-TRC-230** `lib.rs` of a split crate carries only `#![forbid(unsafe_code)]` and `doc` attributes: an
  attribute on `mod shell` or `mod core` (`#[macro_use]`, `#[allow]`, `cfg_attr`) and an inner `allow` fail; a
  `#[macro_export]` in shell code fails; core code has no `#[macro_use]` or `#[macro_export]`.
- **OA-TRC-231** Shell code of a split crate may not `impl` a type or trait that its core module defines,
  spelled by name, by path (`crate::core::`, `super::core::`), through a `use .. as` rename or through a type
  alias; its own types, std traits on them and a core type as a trait argument are allowed.
- **OA-TRC-232** Every core and split crate declares `[lints] workspace = true` and has `#![forbid(unsafe_code)]`
  as an inner attribute at the top of `src/lib.rs` (`oa-ieee` included); core code has none of the tokens
  `unsafe`, `extern`, `#[link`, `no_mangle`, `export_name`, `link_section`.
- **OA-TRC-233** Core code may not silence the type-name lint (`non_camel_case_types`, `nonstandard_style`,
  `bad_style`) or define a type alias that is not CamelCase; `X::<float method>` with a qualifier `X` that is
  not `oa_math`, `oa_ieee`, a core crate, `self`/`super`/`crate`, a module the crate declares or (for the
  Euclidean pair) an integer type fails.
- **OA-TRC-234** Core code may not call `as_ptr`, `as_mut_ptr`, `.addr(`, `expose_provenance`, `ptr::eq`,
  `ptr_eq`, name `usize`/`isize` `MAX`, `MIN` or `BITS`, use `size_of`/`align_of` outside a `const _: () =
  assert!(..)` size guard, use `concat!`, `stringify!` or `format_args!`, or cast to a fn pointer.
- **OA-TRC-235** A core `pub fn` (`pub(crate)` included) whose signature names `Fn`, `FnMut`, `FnOnce` or `dyn`,
  takes `impl Trait` as a parameter or has a bound or `where` clause fails unless
  `tools/oa-trace/core-callbacks-allowlist.txt` lists it as `crate file.rs::fn reason`; an entry that matches no
  signature, has no reason or is malformed fails.
- **OA-TRC-236** `.to_bits()` in core code (tests excepted) has the receiver `canon_nan(..)`; `oa-math` is exempt.
- **OA-TRC-237** The platform float-method calls in non-test code of an unsplit crate may not exceed the number
  recorded for it in `tools/oa-trace/unsplit-float-budget.txt`; a missing, stale, doubled or malformed entry
  fails; the counts are printed.
- **OA-TRC-238** A dependency inline table over several lines is read as one entry of its own key.
- **OA-TRC-239** `rust-toolchain.toml` pins 1.89.0 with the components `clippy` and `rustfmt`, as the CI workflow
  installs it; `fuzz/rust-toolchain.toml` pins the fuzz nightly.
- **OA-TRC-240** A turbofish (`::<..>`, any spacing) between a method name and its parentheses changes no rule:
  float methods, `.addr(`, `to_bits` and the unsplit float count all still match.
- **OA-TRC-241** A core `pub fn` inside an `impl` whose generics or `where` clause carry a bound, with a bare
  `fn(..)` pointer type in its signature, and a `pub struct`, `enum`, `union` or `type` holding an `Fn*`, `dyn`
  or `fn(..)` type need an allowlist line like any other callback.
- **OA-TRC-242** `canon_nan` and `canon_nan_f32` in core are `oa_math`'s: reached as `oa_math::canon_nan(..)`
  (an import is not allowed, see OA-TRC-259); a fn, binding, method or import of that name from anywhere else
  fails. The bits and bytes of a float are OA-TRC-258.
- **OA-TRC-243** `&raw const`/`&raw mut`, the identifier `Pointer`, `type X = usize;` and `isize`, `<usize>::MAX`
  and a `cfg`, `cfg!` or `cfg_attr` naming `debug_assertions` fail in core code; `debug_assert!`, `alloc::format`
  and `format!` pass; `core::hash`, `core::cell` and `alloc::rc` still fail.
- **OA-TRC-244** Every `pub trait` (unrestricted `pub`, `unsafe` included) in core code is sealed, meaning one of
  its supertraits is reached through a module the crate declares non-public (`mod sealed { pub trait Sealed {} }`
  and `pub trait T: sealed::Sealed`, or `Sealed` imported through that module), or is listed in
  `tools/oa-trace/core-callbacks-allowlist.txt` as `crate file.rs::TraitName reason`. A `pub use` of the sealing
  trait and a blanket `impl<X> sealed::Sealed for X` un-seal it and fail. The sealing trait itself, `pub(crate)`
  and private traits and test-only ones are not listed.
- **OA-TRC-245** In an item the shell can reach (plain `pub`; a method of a `pub trait`; a `pub` field), every
  generic bound (angle brackets, `where`, the `impl` block around a method) and every `impl Trait` argument is
  `Sized`, `?Sized`, a lifetime or a sealed trait of a core crate (`Copy` is not, it implies `Clone`); `Clone`, `PartialEq`, `Eq`,
  `PartialOrd`, `Ord`, `Default`, `Debug`, `Hash`, `Iterator`, `Into` and every other trait fail unless the
  allowlist names the item. Private and `pub(crate)` items may carry any bound, a type parameter with no bound
  is not checked; the header of an `impl` is OA-TRC-252. A bound is read through parentheses, `?` and
  `for<..>`; one that still has no name (anything but `?Sized` or a lifetime) fails.
- **OA-TRC-246** `Fn`, `FnMut`, `FnOnce`, `dyn` and a `fn(..)` pointer in the signature of a reachable item (OA-TRC-245),
  in a `pub` field of a `pub` struct or union, in the body of a `pub enum` or `pub type`, or by naming a type
  alias of the same crate (private or not) whose body holds one, fail unless the allowlist names the item.
  Private and `pub(crate)` items, and bodies, may use closures, `dyn` and fn pointers.
- **OA-TRC-247** `total_cmp`, `is_sign_negative`, `is_sign_positive` and `copysign` are banned in core code (`oa-math`
  excepted), method or path, and so is `signum` on a float (an integer's `signum` is not seen); the failure names
  `oa_math::cmp_canon_f64`/`_f32`, `is_sign_negative_canon_f64`/`_f32` and `copysign_canon_f64`/`_f32`, which
  take the sign and order after `canon_nan`. Every use in the real core crates is migrated.
- **OA-TRC-248** `to_bits` and `to_le_bytes`/`to_be_bytes`/`to_ne_bytes` on a float are found also as a path used
  as a value (`.map(f64::to_bits)`), as `<f64>::to_bits(..)` and `<f32>::..`, on a tuple-struct float field
  (`struct P(f64)`, `self.0`), on a name bound by a tuple pattern with float types (`let (a, b): (f64, f64)`) or
  a tuple type, on a name bound by an untyped `let` whose initializer mentions a float literal, a float-typed
  name, a float field, a float method or function or an `as f64` cast (an integer cast at the end of the
  initializer, or a later `let` of the same name, makes it not a float), and on a field, tuple field, function
  return type or constant that any other core crate declares as a float. Whatever is left is stated in the
  RULESET's known lexical limits.
- **OA-TRC-249** `into_raw`, `into_raw_parts`, `from_raw`, `leak`, `as_ptr`, `as_mut_ptr`, `as_ptr_range`,
  `as_mut_ptr_range`, `addr_of`, `addr_of_mut`, `.addr(`, `expose_provenance` and `with_exposed_provenance` fail
  in core code.
- **OA-TRC-250** The `src/lib.rs` of every crate of class core (`oa-ieee` included) and split has, at the top level and
  outside test code, `#[cfg(not(target_pointer_width = "64"))]` followed by `compile_error!(..);`, so the crate does
  not build for a target whose `usize` is not 64 bits. The attribute stands alone: at the start of the file, or
  after the `]` of an inner attribute, a `;` or a `}`, never directly after another outer attribute
  (`#[cfg(any())]` stacked on it). In a split crate's `lib.rs` this is the one attribute and the one macro call
  allowed besides `mod core;`, `mod shell;` and re-exports (B7). That is the one target cfg core code may have;
  any other, any other `target_pointer_width` cfg included, still fails. The check reads the string, so `"32"`, a
  missing `compile_error!` or a guard inside a module fails.
- **OA-TRC-251** A float `min`, `max` or `clamp` (a float receiver or float argument by the evidence of
  OA-TRC-248, or the path `f64::max`, `<f32>::min` and so on, also as a value in `fold(.., f64::max)`) fails in
  core code (`oa-math` excepted), with `oa_math::min_f64`/`max_f64`/`clamp_f64` (and the `f32` forms) named, whose
  results for the zeros and the NaN are defined (OA-MATH-036). Integer and iterator `min`/`max`/`clamp` pass.
- **OA-TRC-252** The header of every `impl` in core code (inherent or trait, any self type: `&F`, `Box<F>`,
  `Wrap<T>`, `Box<dyn Fn()>`) is a boundary: its generic bounds, `where` clause and callback types are judged
  like those of a reachable item (OA-TRC-245, 246), and a trait `impl`'s are judged whether or not it has `pub`
  methods; the body of an impl is core's own code. An inherent `impl` header counts for its plain `pub` methods.
  The allowlist names a header by trait and self type with their generic arguments and no spaces
  (`impl@Default/for/Wrap<T>`, `impl@Wrap<T>`), not by a head word.
- **OA-TRC-253** A `pub trait` is sealed only by the leading path of a supertrait (`sealed::Sealed`), never by a
  path inside its generic arguments (`Iterator<Item = sealed::Private>`), and a `use` tree is read per item
  (`use crate::{sealed::Sealed, open::Other}` seals through `Sealed` only). `pub use` of any glob, and of a sealing
  trait, fails, and so does a `pub use` of a module that holds one (`crate::sealed`, `sealed::{self}`).
  A module is reachable only if it and every module around it is `pub`, so a `pub mod` inside a private module
  seals. A blanket impl of a sealing trait fails when a type parameter appears anywhere in the self type.
- **OA-TRC-254** A type alias that holds an `Fn*`, `dyn` or `fn(..)` is resolved through other aliases of the crate
  (`type B = Vec<A>;`, in any order, generic or not), so a reachable signature or field that names any of them
  fails. An `as` rename in any `use` of core code fails.
- **OA-TRC-255** The float evidence of OA-TRC-248 follows type aliases whose body mentions a float (`type V3 =
  [f64; 3]`, `(f64, f64)`, `f64`, and an alias of an alias), also in struct fields, and follows functions that
  return a float aggregate (`pair().0`, `make()[0]`, `let p = make();`). Aliases are matched by name over all core
  crates; the rest is in the RULESET's known lexical limits.
- **OA-TRC-256** A name bound to an expression whose outermost shape is an integer (`.count()`, `.len()`,
  `usize::try_from(..)` with `?`/`.unwrap()`, or a final `as <integer>`) is not float evidence, whatever the
  expression mentions inside.
- **OA-TRC-257** `fmt::Arguments` (it carries the caller's `Display` impls) is not taken by a reachable item.
- **OA-TRC-258** (an integer primitive name cannot be declared, renamed or made a generic parameter, in core or, for `signum`, anywhere) In core code a `to_bits` token fails (method or path, any qualifier) unless it is the method on
  the result of `oa_math::canon_nan(..)` / `canon_nan_f32(..)`, alone or in extra parentheses. `to_le_bytes`,
  `to_be_bytes` and `to_ne_bytes` are allowed only as a path with an integer primitive qualifier
  (`u64::to_le_bytes(x)`); the method form fails whatever the receiver. No receiver is inferred, so a shadowing
  closure parameter, a `match` binding, a type alias, `<f64 as T>::to_bits`, a user `len()` or a struct-literal
  field cannot pass. Planted failing and passing cases, the review's bypasses and RT-281 among them.
- **OA-TRC-259** In core code the helpers of `oa_math` (`canon_nan`, `canon_nan_f32` and every public function
  of `order.rs`, listed in the checker and compared with the source by a test) are called only as
  `oa_math::<name>(..)`. A `use` of one, `use oa_math::*`, and any other occurrence of the name (a bare call, a
  local, a parameter, a definition, a path through another crate) fails. The planted case imports `canon_nan` and
  passes a parameter of that name; it fails on both. `oa-math` itself defines them. `oa_math` itself is only the
  external crate: a core `mod oa_math`, `use .. as oa_math`, `extern crate .. as oa_math`, a local of that name or a
  `crate::oa_math` path fails. A test compares the list with the public functions of `order.rs` and `nan.rs`
  (indented, `const` and re-exported forms included) and with the crate root's re-exports.
- **OA-TRC-260** In non-test code of every crate of the workspace (`src`, `examples`, `benches`, any class), the
  five names `total_cmp`, `is_sign_negative`, `is_sign_positive`, `copysign` and `signum` (method, path call or
  path as a value) fail, except `signum` as an integer path (`i64::signum(x)`) and the file
  `crates/oa-math/src/order.rs`. Code uses `cmp_canon_*`, `is_sign_negative_canon_*`, `copysign_canon_*` and
  `signum_canon_*` of `oa_math`. A site the core scan reports is reported once. Test directories, `#[cfg(test)]`
  items, comments and strings are not read; a crate-root `build.rs` is not scanned and the workspace has none.
- **OA-TRC-261** `capacity` as a method call, as any path (`Vec::capacity`, `Vec::<u8>::capacity`, a path value
  passed to `map` or bound by `let`) and `spare_capacity_mut` fail in core code, since the allocator chooses the
  value; a field named `capacity` and `with_capacity` do not, and `try_reserve`-style probes are left alone. The
  allocation probe of the display tests is in a shell module.
- **OA-TRC-262** The only C ABI unsafe exception is the exact `crates/openatca-core-ffi` package classified `shell`,
  with local `unsafe_code = "deny"`, explicit runtime Clippy denials, exact direct dependencies `oa-geo`,
  `oa-ieee`, `oa-math`, `oa-sha256`, `oa-csv`, `oa-json`, and `oa-xml`, an exact named provisional export inventory enforced by `oa-trace`, and
  exactly `src/lib.rs`, unsafe boundary `src/ffi.rs`, and safe adapter `src/text.rs` in its Rust source inventory. The root denies unsafe; `text.rs` forbids unsafe; only `ffi.rs` has one
  module-level unsafe allowance, and each unsafe block has an immediately preceding `// SAFETY:` comment. The
  checker also pins the reviewed unsafe-block counts by owning function. A
  different package name/path/class, extra source file, dependency, allowance, or unexplained unsafe block fails.
- **OA-TRC-263** The WASM display-shell omission is accepted only for `oa-display`, with the exact inverse
  `wasm32-unknown-unknown` cfg on both `mod shell` and its shell re-export, and `oa-sealed` declared exactly once
  under the matching non-WASM Cargo target table. Wrong packages, targets, modules or unconditional dependencies
  fail closed; this exception does not permit shell code in `core`.
- **OA-TRC-264** The `wasm32-unknown-unknown` width-guard exception names exactly the reviewed F2 runtime closure
  packages in `WASM32_PACKAGE_ALLOWLIST`; every other core or split package remains 64-bit only.
- **OA-TRC-265** `oa-demo-wasm/build.rs` matches the reviewed guarded-input and two-output source
  shape. No additional file or process effects are accepted; a changed build script requires a
  deliberate update to the checker’s pinned source and negative regressions.

- **OA-TRC-266** The F1a dependency check reads offline Cargo metadata for every workspace package and dependency kind, refuses cycles, refuses outside-repository dependencies without an adjacent `F1-APPROVAL: <id>` whose id names an entry for that package and dependency in `docs/assurance/external-dependencies.json`, and refuses every core-to-shell or core-to-tool edge. Internal path dependencies must resolve to a classified workspace package. A missing or malformed register fails the check.
- **OA-TRC-267** The B9 unsplit list names only crates declared unsplit; a stale name fails. In
  CI the unsplit allowlist and the platform-float budget may only shrink against the base commit:
  a new crate, a new budget entry or a raised budget fails, naming the crate.
- **OA-TRC-268** The candidate version description refuses a trace report that records a failure
  (a requirement without tests; an unknown, malformed or duplicate ID; an I/O error; a class-check
  failure; a hazard-trace issue; an accreditation error) and one that lacks any of its closing
  PASS sections.
- **OA-TRC-269** Every `uses:` in a workflow names a 40-character commit SHA or a local action; a
  tag or branch fails, naming the line.
- **OA-TRC-270** `oa-web-demo`, the browser shell of the web demo, is the second reviewed scalar ABI package:
  exactly `tools/oa-web-demo`, classified shell, with the reviewed manifest and lint inventory (one dependency,
  `oa-demo-engine`, no build script), exactly the Rust files `src/lib.rs` and `src/abi.rs`, and those two files
  equal to their pinned snapshots. An unsafe operation, a further export, a loosened lint, another dependency, a
  build script or another source file fails.

### Hashing (oa-sha256)

- **OA-SHA-001** Computes SHA-256 per FIPS 180-4, matching every NIST CAVP SHA-256 byte-oriented
  test vector (short, long and Monte Carlo messages).
- **OA-SHA-002** Hashes streamed input incrementally with the same result as one-shot hashing,
  for every split point of the test messages.
- **OA-SHA-003** Matches the straightforward reference implementation on 10,000 deterministic
  pseudo-random messages of 0 to 2,000 bytes, hashed one-shot and in chunks at random split points.
- **OA-SHA-004** Reports throughput in MB/s at 1 KiB, 64 KiB and 8 MiB (release builds only,
  informational, no assertion on speed) alongside the system `sha256sum` when present.
- **OA-SHA-005** Hashes frames with the x86-64 SHA extensions where the CPU reports `sha`, `sse2`,
  `ssse3` and `sse4.1`, and with the portable rounds otherwise, after `force_scalar` and on other
  architectures. Both paths give the same digest: every message length from 0 to 1,100 bytes,
  random buffers up to 40 MB, a message split at every byte and the NIST vectors match the
  portable code, and the `sha256-paths` fuzz target compares them. The `unsafe` code is the
  `oa-sha256-ni` crate's `src/shani.rs` alone, each block with a `SAFETY` comment naming the CPU
  feature, `unsafe_op_in_unsafe_fn` is denied, and `tools/allocator_validation.py` checks that the
  one `allow(unsafe_code)` is on `mod shani` and that no other file has `unsafe`; `oa-sha256` stays
  safe code. With `OA_REQUIRE_SHA_NI=1` (set on the x86 test and fuzz jobs) a CPU that lists
  `sha_ni` must be on the SHA extensions path, and those jobs fail on a runner that has no `sha_ni`, so the
  hardware path is never left untested. The console and `regional-scale-load` take `--scalar-sha256`, which puts the frame digests
  (and only those: every other hash is on the portable rounds already) on the portable rounds, print the path in
  use at start, and the console's `settings.tsv` records it (`sha256_rounds`). It exists so a 3,840x2,160 frame (33 MB) is hashed in about a seventh of the
  time (OA-REG-089).

### Archives (oa-zip)

- **OA-CORE-005** Reusable ZIP and NASR packages have no project-specific sealed-data dependency.
  ZIP accepts caller-owned bounded readers; every OpenATCA private archive/data caller retains
  guarded opens on the descriptor actually consumed. Generic library path conveniences do not
  apply project policy; private real-data/seal tests live in the guarded caller harness.
- **OA-ZIP-001** Reads ZIP archives (central directory, local headers, stored and deflate
  entries), rejecting encrypted, multi-disk and ZIP64-beyond-limits archives with a clear error.
- **OA-ZIP-002** Inflates DEFLATE streams per RFC 1951 (stored, fixed and dynamic Huffman
  blocks), verifying each entry's CRC-32 and uncompressed size.
- **OA-ZIP-003** Enforces limits on entry count, uncompressed size per entry and total, and
  compression ratio, so a crafted archive cannot exhaust memory or disk.
- **OA-ZIP-004** A ZIP64 extra field must hold exactly the values whose central-directory field
  is 0xFFFFFFFF, once; any other combination is rejected. An archive entry cannot be built
  outside the parser.

- **OA-ZIP-005** The streaming inflater (`Inflater`) takes input in pieces of any size and gives
  exactly the output of the one-shot `inflate` for every chunking from 1 byte up, for stored,
  fixed and dynamic blocks; it reports the bytes it consumed and the end of the stream, so bytes
  after the stream are left to the caller; and `inflate` is built on it. Output reaches the sink
  in runs of at most one window, and an error from the sink is returned unchanged.
- **OA-ZIP-006** The streaming inflater and the gzip reader keep hard limits: a total output cap
  (across all members for gzip) and a compression-ratio cap above a small exempt size, each its
  own error; a gzip bomb stops at the cap with an error and the good prefix delivered.
- **OA-ZIP-007** The streaming inflater and gzip reader allocate only when created: a fixed
  32 KiB window, three Huffman tables and fixed-size arrays, and no growable collection. The
  window and the tables keep their address and size through pushes, resets and members. (A
  counting allocator needs an `unsafe` impl, which RULESET A0 forbids in this crate, so the check
  is on the buffers themselves.)
- **OA-ZIP-008** The gzip reader parses every header form (FEXTRA, FNAME, FCOMMENT and FHCRC in any
  combination), verifies CRC-32 and ISIZE, and reads concatenated members, identically for every
  chunking from 1 byte up and in agreement with the system `gzip`. The test requires the system
  `gzip`.
- **OA-ZIP-009** Each kind of gzip damage has its own error: bad magic (first and second byte,
  and at a later member), unsupported method, reserved flags, over-long name, header CRC-16,
  invalid DEFLATE data, CRC-32 and ISIZE; after an error the reader refuses further input.
- **OA-ZIP-010** A gzip stream cut short (a file a crash left after a sync flush) is read up to the
  cut: `finish` reports it truncated, with the stage (header, data, trailer), the bytes recovered
  from the unfinished member and how many of them lie before its last sync flush; all of it was
  delivered; the cut is never reported as success and never an error that loses the good data;
  a cut after a flush recovers exactly the flushed data, at every cut point.
- **OA-ZIP-011** Never panics: every byte flip, deletion, insertion and truncation of valid
  streams, and seeded noise in several chunkings, give output and errors for the streaming
  inflater and the gzip reader; the streaming inflater gives the same output and error for every
  chunking of the same input.
- **OA-ZIP-061** A repeated entry name is refused with `DuplicateName` (the first repeat in
  directory order), exactly and at any length; the check costs time proportional to the total
  name bytes, not to the square of the entry count: ten thousand 4,096-byte names sharing a
  4,093-byte prefix parse in seconds.
- **OA-ZIP-062** Offsets read from the archive (the zip64 locator and record, a local header) are added to constants with checked
  arithmetic: a value that would wrap is a typed truncation error, never a panic or a wrapped offset.
