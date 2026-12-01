# OpenATCA requirements register

Every requirement has a stable ID. Every requirement must be linked to at least one test or Kani
harness that carries the tag `// REQ: <ID>` on the line above it. `oa-trace` fails the build if a
requirement has nothing linked, or a tag names an ID that does not exist. It checks the links
only; whether the tests pass and the proofs hold comes from running them.

IDs are never reused. A withdrawn requirement stays in the register marked WITHDRAWN.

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
- **OA-RTE-003** Airway expansion follows only a contiguous supported forward sequence from the exact entry to exit, retains MEA data, and refuses a gap or unsupported reverse constraints.
- **OA-RTE-004** Supported CIFP IF/TF/DF procedure transitions preserve exact point and transition identity and their published altitude, speed and turn constraints; unsupported path terminators are refused.
- **OA-RTE-005** Malformed model columns, exhausted work limits and invalid route-step counts are refused atomically with no partial converted route and with bounded refusal accounting.
- **OA-RTE-010** The normalized route instruction parser preserves full fix identity and refuses labels or numeric fields that exceed their declared bounds rather than truncating them.
- **OA-RTE-011** Parser refusals account for admitted, refused and unexamined instruction suffixes; an overlong input whose instruction count is unknown is reported as such, and step limits are explicit.
- **OA-RTE-012** The route command converts a supplied model snapshot and binds the report to the exact snapshot and instruction bytes with their SHA-256 hashes.
- **OA-RTE-013** The route command refuses a sealed snapshot path before conversion output is written.

### Synthetic demo scenarios (oa-demo-scenario)

- **OA-DEMO-001** A normal-landing approach final requires exactly one published MAP marker in
  CIFP description column 43, includes the MAP fix, and excludes later missed-approach legs from
  normal-landing geometry. Missing or ambiguous MAP markers refuse the final route.

- **OA-DEMO-002** The browser engine accepts every i32 pointer coordinate without arithmetic
  overflow. A point outside the target pick radius produces a normal miss and no selection;
  valid target picking retains its existing nearest-target semantics.

### Traceability (oa-trace)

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

- **OA-TRC-266** The F1a dependency check reads offline Cargo metadata for every workspace package and dependency kind, refuses cycles, refuses outside-repository dependencies without an adjacent F1 approval reference, and refuses every core-to-shell or core-to-tool edge. Internal path dependencies must resolve to a classified workspace package.

### Hashing (oa-sha256)

- **OA-SHA-001** Computes SHA-256 per FIPS 180-4, matching every NIST CAVP SHA-256 byte-oriented
  test vector (short, long and Monte Carlo messages).
- **OA-SHA-002** Hashes streamed input incrementally with the same result as one-shot hashing,
  for every split point of the test messages.
- **OA-SHA-003** Matches the straightforward reference implementation on 10,000 deterministic
  pseudo-random messages of 0 to 2,000 bytes, hashed one-shot and in chunks at random split points.
- **OA-SHA-004** Reports throughput in MB/s at 1 KiB, 64 KiB and 8 MiB (release builds only,
  informational, no assertion on speed) alongside the system `sha256sum` when present.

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

## M1 — SWIM input adapters

### XML (oa-xml)

- **OA-XML-001** Accepts the XML declaration with version 1.0 and encoding UTF-8 (any case) or
  none, and an optional standalone pseudo-attribute and UTF-8 byte order mark; rejects any other
  version, any other encoding, and a malformed declaration, each with its own error.
- **OA-XML-002** Accepts elements, attributes in either quote style, namespace declarations,
  comments, CDATA sections and whitespace, and produces a flat struct-of-arrays document in which
  every name, value and text is a span into the input; whitespace-only text between markup is
  not stored. `Parser::new` returns a `Result` (OA-XML-027).
- **OA-XML-003** Accepts character references (decimal and hexadecimal, with any number of digits
  including leading zeros: the body is scanned to its `;`, bounded only by the input) and the
  five predefined entities, and flags the attribute values and text that contain them. A value
  above U+10FFFF is `BadChar` however it is written.
- **OA-XML-004** Rejects any DOCTYPE, wherever it appears, with a dedicated error, so that
  entity-expansion (billion laughs) and external-entity (XXE) documents are refused.
- **OA-XML-005** Rejects processing instructions other than the XML declaration.
- **OA-XML-006** Rejects undefined entities and malformed or out-of-range references, with the
  offset of the reference.
- **OA-XML-007** Rejects input that is not valid UTF-8, with the offset of the first bad byte.
- **OA-XML-008** Rejects characters outside the XML 1.0 `Char` production, whether raw (in text,
  attribute values, comments, CDATA and names) or written as a character reference; U+FFFE
  and U+FFFF are `BadChar` everywhere.
- **OA-XML-009** Rejects mismatched end tags, unclosed elements, input that ends inside markup,
  and malformed tags, names and attributes. Every truncation of a valid message is reported
  at the end offset: `UnexpectedEof` when the input stops inside markup (a tag, attribute, end
  tag, comment, CDATA section, reference, the XML declaration or the opening of one),
  `Unclosed` when it stops between complete markup with elements open, `NoRoot` before any
  root, `Utf8` inside a multi-byte character.
- **OA-XML-010** Rejects duplicate attributes on one element, by qualified name and by expanded
  name (namespace URI and local name, Namespaces in XML 1.0 section 6.3: `a:x` and `b:x`
  bound to one URI are duplicates, wherever on the element the declarations sit). The cost
  per element is O(a^2) in its attributes, `a` at most `max_attrs_per_elem` (64 by default).
- **OA-XML-011** Rejects text, elements and other markup before or after the root element;
  whitespace and comments are allowed there.
- **OA-XML-012** Rejects an undeclared namespace prefix on an element or attribute, honouring
  declaration scope; `xml` is predefined.
- **OA-XML-013** Resolves an element's or attribute's prefix to its namespace URI span through
  the in-scope declarations, with a free function, including default namespaces, `xmlns=""` and
  unprefixed attributes. Each element carries the head of a chain of its in-scope
  declarations, so a call follows at most `max_ns_bindings` links (OA-XML-022).
- **OA-XML-014** Decodes a span's references into a caller-supplied buffer and fails, without
  writing past it, when the buffer is too small. All or nothing: on any error (too small, bad
  reference, span out of range) the buffer is unchanged. It validates and measures in a first
  pass and writes in a second, because restoring would need a saved copy of the buffer, which
  cannot be had without allocating.
- **OA-XML-015** Compares a span to a string, decoding references on the fly without allocating,
  and returns the error `decode_into` would return for the same span: it does not stop at the
  first mismatch, so the rest of the span is validated either way.
- **OA-XML-016** Enforces every limit (input bytes, depth, elements, attributes, attributes per
  element, name length, text nodes, namespace bindings in scope): a message at the limit parses and one unit over is refused
  with an error naming the limit and the byte offset.
- **OA-XML-017** Never panics: every truncation, every single-byte replacement, deletion and
  duplication of valid messages, and arbitrary byte strings, give a document or an error.
- **OA-XML-018** Every error carries the byte offset of the problem and a readable message.
- **OA-XML-019** A parser is reusable: tables keep their construction-time capacity across
  parses (no allocation after initialisation), and no state leaks from one message to the next,
  including after a failed parse.
- **OA-XML-021** The element table is a consistent tree: parents, first children and next
  siblings agree, and a walk from the root visits every element once.
- **OA-XML-022** The namespace bindings in scope at any point (the sum of the declarations over
  the open elements) are limited by `max_ns_bindings`, default 64, and the binding table has
  exactly that capacity, so every prefix lookup, while parsing and in `resolve_elem_ns` and
  `resolve_attr_ns`, is at most that many comparisons. The real corpus (19,025 messages)
  peaks at 15 bindings in scope; 64 is 4x that, rounded up to a power of two. In the worst
  case the default admits (64 live, the prefix found last) parsing costs under 10x the
  time per byte of the same message without the prefix.
- **OA-XML-023** Names follow the XML 1.0 fifth-edition `NameStartChar` and `NameChar`
  productions exactly, decoding UTF-8 code points, with an ASCII fast path; a colon only
  separates one prefix from a local name, and neither part may be empty.
- **OA-XML-024** Rejects the reserved namespace bindings: `xmlns:xml` bound to anything but the
  XML namespace, any other prefix or the default namespace bound to the XML namespace, and
  any binding of `http://www.w3.org/2000/xmlns/`.
- **OA-XML-025** Normalises on decode, not in the spans: `decode_into` and `span_eq_str` take a
  `SpanKind`. Text: `\r\n` and a lone `\r` become `\n` (XML 1.0 section 2.11). Attribute
  value: a literal tab, `\n`, `\r` or `\r\n` each become one space (section 3.3.3, CDATA
  type); character references are never normalised. A value that needs decoding for either
  reason is flagged; the fast path allocates nothing. CDATA sections are not flagged and
  keep their line ends raw (a recorded deviation).
- **OA-XML-026** A span that does not lie inside the input is `SpanOutOfRange` in every public
  function that takes a span, never an empty value.
- **OA-XML-027** `Parser::new` returns a `Result`. Every limit has a hard ceiling
  (`Limits::CEILING`: input bytes `i32::MAX`; elements, attributes and text nodes 16,777,216;
  depth and name length 65,536; attributes per element and namespace bindings 1,024), and
  input bytes, depth, elements and name length must be at least 1; a violation is
  `LimitsInvalid` naming the limit. Tables are reserved with `try_reserve_exact`, so a limit
  too large to allocate is `LimitsInvalid` too, never an abort.
- **OA-XML-028** The pieces of an element's text that a comment or CDATA section splits are several
  text nodes of one owner, and `decode_text_run` joins them as XML 1.0 defines the element's
  character data (`12<!--x-->34` and `<![CDATA[12]]>34` are `1234`), decoding each as text and
  bounded by the output buffer (`OutputTooSmall` past it). Whitespace-only text is still layout
  and not stored, except next to text or a CDATA section of the same element (`a<!--c--> <!--d-->b`),
  where it is data.
- **OA-XML-029** A namespace declaration's value is an attribute value: references (and attribute
  normalisation) are expanded before it is stored, into a buffer reserved in `Parser::new`
  (2,048 bytes per binding slot; overflow is `Limit` on namespace bindings). Every namespace
  comparison uses the expanded URI: duplicate expanded attribute names, the reserved `xml` and
  `xmlns` bindings, and what `resolve_*_ns` returns, which a decoder reads with `ns_uri_bytes`.

### SCDS feed frames (oa-feed)

Format: `docs/FEED_FRAMES.md`. The bridge itself (`adapters/scds-bridge`, Java) is outside code
under RULESET F6 and is verified by its live run, not by the cargo tests.

- **OA-FEED-001** A frame of any kind round-trips every field exactly (kind, flags, seq, receive
  time, JMS timestamp, payload, raw bytes, stream offset), including empty and 300-byte payloads
  and extreme integer values.
- **OA-FEED-002** The reader decodes the golden vector produced by the bridge's Java encoder,
  and the Rust encoder produces the same bytes.
- **OA-FEED-003** Frames are identical however the stream is chunked: every two-way split point
  at the start and end of a mixed stream, and chunk sizes from 1 byte up.
- **OA-FEED-004** A CRC mismatch is reported as a CRC error at the frame's byte offset; the
  reader resynchronises to the next good frame and counts the skipped bytes exactly, at every
  chunk split.
- **OA-FEED-005** Bytes that are not a magic are reported as a bad-magic error at their offset
  and skipped exactly up to the next frame.
- **OA-FEED-006** A length above 4 MiB is refused as an oversize error as soon as the header is
  present, without waiting for the payload, and the reader resynchronises.
- **OA-FEED-007** An unknown kind (including 0) is refused with its own error and the frame is
  skipped.
- **OA-FEED-008** A stream that ends inside a frame gives a truncated-tail error with the bytes
  present; leftover bytes during resynchronisation are counted as skipped and not reported
  twice.
- **OA-FEED-009** Never panics: every byte flip, truncation, insertion and deletion of a valid
  stream, and 200 000 bytes of seeded noise in several chunkings, give frames and errors; every
  input byte is either in a delivered frame or counted as skipped.
- **OA-FEED-010** The reader runs in a fixed caller-supplied buffer of one maximum frame, refuses
  a smaller one, accepts a frame with a 4 MiB payload, takes only what fits on a push and never
  stalls; a payload above 4 MiB cannot be encoded.
- **OA-FEED-011** Health counts frames, messages, payload bytes, minimum and maximum payload size,
  the payload-size histogram, redelivered messages and rejects.
- **OA-FEED-012** Health reports message rates over the last complete second and the last 60
  seconds, from fixed ring buffers, with injected times; a stale ring reads as empty.
- **OA-FEED-013** Health counts sequence gaps (and the frames missing), duplicates and
  regressions.
- **OA-FEED-014** Health puts latency (receive time minus JMS timestamp) in a fixed-bin
  histogram, counts negative values as clock skew apart from the histogram, counts messages with
  no timestamp, and reports p50 and p95 (bin upper edge, ms) and the exact maximum.
- **OA-FEED-015** STATUS frames set the connected or disconnected state and count reconnect
  attempts with their announced delay.
- **OA-FEED-016** Time since the last frame is computed from the injected clock and never
  negative.
- **OA-FEED-017** The hot structs (frame view, rate slot, health record) keep their budgeted
  sizes with no hidden padding (RULESET A7).
- **OA-FEED-018** Replaying recorded files gives an identical health record and summary every
  time, equal to reading the same bytes as one stream, from frame fields only (never the clock).
- **OA-FEED-019** Recording rotates at the size limit on frame boundaries, names files
  `<feed>-<UTC start>-<NNNN>.oaf` (raw; `.oaf.gz` when compressed, OA-FEED-026) with a
  zero-padded counter from 0001 within one naming second. If the local clock steps back while
  recording, each new file keeps the latest naming second and advances its counter so name order
  remains creation order. These rotations are counted. Recording counts existing files toward
  the total cap and stops once with a warning at the cap. Default recording never deletes files;
  explicit measured-retention mode may remove only expired segments with its exact ownership marker
  (OA-FEED-192 to OA-FEED-195).
- **OA-FEED-020** UTC file names and timestamps are correct calendar times, including leap days
  and times before 1970.
- **OA-FEED-021** Every frame error carries and prints the byte offset of the problem.
- **OA-FEED-022** The command line accepts the documented forms and refuses missing or malformed
  arguments, exclusive options and unknown flags.
- **OA-FEED-023** The `oa-feed` binary in `--stdin` mode reads frames, prints a health line,
  records the input byte for byte (`--record-raw`), and `oa-feed replay` of the recording prints the same figures
  on every run.
- **OA-FEED-024** The latency histogram has 10 ms bins to 100 ms, 100 ms bins to 1 s, 1 s bins to
  60 s, 10 s bins to 600 s and one overflow bin; each bin's upper edge is the next bin's start,
  and a p50, p95 or maximum in the overflow bin prints as `>=600000`.
- **OA-FEED-025** Latencies of 7 to 10.5 s (as measured on the live TBFM feed) fall in distinct
  1 s bins, and p50, p95 and the maximum come out as numbers in that range; a printed quantile never exceeds the maximum.
- **OA-FEED-026** `--record` writes `<feed>-<UTC start>.oaf.gz` (gzip, level 6) and
  `--record-raw` keeps the plain `.oaf`; the two are exclusive; the recorded frames are the input
  frames exactly.
- **OA-FEED-027** A compressed recording is sync-flushed when the local whole second changes in
  either direction, on a write or an idle flush. It is also flushed on rotation and exit (each
  file is finished with its trailer): a file read while recording, or after a crash, holds every
  frame up to the last flush.
- **OA-FEED-028** Rotation and the total cap count the compressed bytes on disk, including
  existing `.oaf` and `.oaf.gz` files, rotate on frame boundaries, and stop once at the cap. Default
  mode never deletes a file; opt-in measured retention follows OA-FEED-192 to OA-FEED-195.
- **OA-FEED-029** Replay chooses gzip or raw from the file's first bytes, not its name, even when
  the source returns one byte per read.
- **OA-FEED-030** Replaying a compressed recording gives a health record, summary and byte count
  identical to replaying the same frames uncompressed; a file cut by a crash replays every frame
  up to the cut and is reported truncated with the bytes recovered; damaged gzip data is
  reported and the frames before it still replay.
- **OA-FEED-031** The `oa-feed` binary in `--stdin` mode records a compressed file that
  `gzip -t` accepts and that decodes to the input, and `oa-feed replay` of it prints exactly what
  replay of the raw recording prints.
- **OA-FEED-032** The real SCDS recordings under `OPENATCA_SCDS_REC` (`*.oaf`) converted to
  `.oaf.gz` replay to identical summaries; the test reports the compressed sizes and ratios.
  Verified by a data run, not in CI.
- **OA-FEED-033** Flush timing and recording file names follow the local clock, not frame
  stamps: a frame stamped far in the future does not stop later flushes or name the file, and frames
  whose stamp is over an hour from local time are counted and reported.
- **OA-FEED-034** The sequence-gap total saturates instead of overflowing when sequence numbers
  jump by more than the counter can hold.
- **OA-FEED-050** A frame whose reserved header bytes (offsets 6 and 7) are not zero is refused
  with its own error kind (`Reserved`) even when its CRC matches, counted by `oa-feed` health and by
  `oa-replay`, and the reader resynchronises after it; `docs/FEED_FRAMES.md` states the rule, and
  every frame the encoder or the bridge writes has zero there (the real recordings replay without
  one).
- **OA-FEED-051** A recording that fails while writing (a write, an idle flush or the final
  finish) is a persistent failed state of the recorder: the failure is kept with its first error,
  every later frame is counted as lost rather than silently dropped, the final summary prints the
  failure and the lost count, and `oa-feed` exits non-zero when a requested recording failed
  (feed consumption may continue, and the log says so). Tested with a writer that fails on demand.
- **OA-FEED-100** (proof) For every sequence number and every reachable health counter, `observe_seq` never
  panics or overflows; a forward jump adds exactly one gap event and the saturated number of missing frames,
  a late frame inside the last gap takes exactly one off `missing` and counts as reordered, and no other frame
  changes `gaps` or `missing`; the open gap stays inside `missing`, and `missing` never exceeds the sum of the
  gap lengths added.
- **OA-FEED-150** Every refused frame (each error kind) adds one to the health `frame_errors`
  figure and moves nothing else; the skipped-byte figure is set from the reader's running total;
  both show as `errors=` and `skipped=` in the summary line.
- **OA-FEED-151** Every latency bin edge is exact: the first value of each bin, one above it and
  one below it (the previous bin) land where documented, negatives land in bin 0 and anything from
  600000 ms in the overflow bin.
- **OA-FEED-152** A frame repeating the last `seq` is a duplicate (including when the expectation
  has saturated at `u64::MAX`) and leaves the expectation unchanged; the expected `seq` is never a gap; one ahead
  is one gap of one missing frame; one below the last is a regression unless it fills the
  most recent open gap (OA-FEED-172).
- **OA-FEED-153** Latency is the receive time in whole milliseconds minus the JMS time: exact
  values land in the maximum and the histogram, equal times are zero (not skew), a stamp ahead by
  one millisecond is skew.
- **OA-FEED-154** The latency quantile is `None` without samples, with a zero denominator, for a
  fraction above one, or in the overflow bin. For other fractions it returns the upper edge of
  the bin holding the rank, without overflowing for any histogram counts or fraction inputs.
- **OA-FEED-155** The summary prints `state=disconnected` after a disconnect STATUS, and
  `lat_p50_ms`, `lat_p95_ms` and `lat_max_ms` all as `-` while there are no latency samples
  (none yet, no JMS stamp, or only clock skew).
- **OA-FEED-156** `push` takes exactly what fits (a full buffer, then one byte over takes 0), an
  emptied buffer takes a full buffer again, and when consumed bytes at the front are in the way it
  compacts so all that then fits is taken and no byte is lost.
- **OA-FEED-157** A frame is delivered exactly when all its bytes are present: one byte short
  waits, exactly one frame and one frame plus one byte or the next magic deliver it; four magic
  bytes and a full header are judged, one byte fewer waits.
- **OA-FEED-158** `offset` is the absolute stream position of the next unconsumed byte after
  several frames, after a resync over garbage (including garbage alone), after a compaction and
  after a truncated end.
- **OA-FEED-159** The recording defaults are a 2 GiB total cap and 256 MiB rotation size, kept
  when only the other option is given.
- **OA-FEED-170** When a flush or the finish of a compressed recording fails, the frames written since the last
  successful flush, which the compressor still held, are counted as lost with the frame that hit the error
  (`lost_frames`); a raw recording holds none back. In opt-in closed-segment sync mode, generic write/flush/finish
  failures also count accepted active-segment frames not classified as lost as persistence-unconfirmed; the write
  that triggers the failure remains counted as lost. Tested with a writer that fails on demand.
- **OA-FEED-171** A recording that stopped at its size cap makes the run exit non-zero with the reason printed
  (`Recorder::exit_reason`; a failure takes precedence over the cap); a healthy recording has no reason. Tested on
  the mapping function.
- **OA-FEED-172** A frame whose `seq` is below the next expected but inside the most recent open gap is counted
  as reordered (`reordered`) and takes one off that gap's missing count, without moving the expectation: 3, 5, 4
  gives missing 0, reordered 1 and regressions 0, and 3, 6, 4 gives missing 1. Only the last gap is kept (start
  and length, fixed size). Any other lower value is still a regression and forgets the gap.
- **OA-FEED-173** Reading a whole stream (`read_frames`, the loop the ADS-B clip loaders share) ends with
  `FrameReader::finish`: the frames before a partial frame at the end are all delivered, and the partial frame,
  whether it stops inside the header or inside the body, is counted once with the damaged frames.

### Compression (oa-deflate)

- **OA-FEED-174** A frame below the next expected `seq` but not below where the last gap began (as opened,
  before any late frame shrank it), and outside the part of that gap still open, is a repeat of a late frame or
  a late frame of a part the gap record no longer covers: it counts as a duplicate and moves neither the
  expectation nor `missing`, so a redelivered late frame (3, 5, 4, 4, 6) makes no false gap. A frame below that
  point is a regression as before.
- **OA-FEED-175** An `OAF2` frame (magic `OAF2`, a u64 `mono_ns` between `jms_timestamp_ms` and
  `payload_len`) round-trips every field exactly, `Frame::mono_ns` gives the monotonic time, and an `OAF1`
  frame in the same stream gives `None`.
- **OA-FEED-176** `OAF2` frames decode identically however the stream is chunked, damage in one is a
  CRC error at its offset with resynchronisation on to the next frame of either version, and every byte
  is delivered or counted skipped.
- **OA-FEED-177** `oa-feed --record` and `--record-raw` store each frame as an `OAF2` frame with the
  recorder's monotonic time since start (not going back), taken when the chunk of input that completed the
  frame was read, before it is queued; a frame that already has one keeps it; the
  other fields and the payload are the input's; a gzip recording of such frames replays.
- **OA-FEED-178** `--duration` is refused above 10 years (`MAX_DURATION_SECS`, 315 360 000 s) and
  `--summary-every` above one day (`MAX_SUMMARY_SECS`, 86 400 s), including `u64::MAX`, at parse time; at the
  limits a run does not panic. Every `Instant` offset in the binary is checked.
- **OA-FEED-179** A feed label is one safe filename component: 1 to 64 ASCII letters, digits, `-`, `_` and `.`,
  not starting with `.`. `--feed` and a label derived from the env file name are refused at parse time, and
  `Recorder::open` refuses one again before touching the directory.
- **OA-FEED-180** `utc_stamp` and `utc_iso` accept Unix times from 0001-01-01T00:00:00Z to
  9999-12-31T23:59:59Z and return `None` outside them; a recording is not named from a clock outside that range.
- **OA-FEED-181** A CRC-work refusal leaves a complete frame buffered at the same offset with no CRC
  bytes charged; retry with sufficient allowance returns that frame and charges exactly the CRC input bytes.
- **OA-FEED-182** A copy-work refusal leaves the reader unchanged and charges no copied bytes; retry copies
  the complete offered input exactly once. A copy allowance equal to the bytes taken passes and one byte less
  is refused; likewise a compaction allowance equal to the buffered bytes that must move passes and one byte
  less is refused with nothing moved.
- **OA-FEED-183** A maximum-size frame with a damaged CRC is refused when its exact CRC byte allowance is one
  short, then reported as a CRC error after retry with the full allowance and charges exactly those bytes.
- **OA-FEED-184** After the first bad-magic byte is reported, a resynchronisation scan refused with zero
  candidate-position allowance retains the unexamined suffix at its current offset; retry finds the next frame,
  counts each examined start position and records every skipped prefix byte. The scan is charged the buffered
  bytes minus three: that allowance passes and one position less is refused.
- **OA-FEED-185** A shared remaining allowance across overlapping corrupt maximum-size frames stops CRC work
  at its exact cap, retains the next candidate on refusal, and after budget renewal yields the valid tail frame.
- **OA-FEED-186** A work refusal is renewable only when its kind-specific required amount fits a fresh profile;
  cumulative counter overflow and amounts above the fresh allowance require explicit stream cancellation. The live
  loop decides each turn by pure functions: it stops only when stopping, the stop condition holds and no input
  or drain is owed; it services when input or a drain is owed, else it receives. A retryable push refusal
  defers with no drain pending, a retryable drain refusal defers with a drain pending, and a refusal a fresh
  allowance cannot satisfy, a counter overflow, or a push that takes no bytes cancels the stream with an error
  naming the refusal, the reader-buffer bytes, the unpushed input bytes and the deferral count.
- **OA-FEED-187** Work cancellation leaves complete buffered frames unclassified as malformed and retains them
  for explicit disposition; only normal end-of-stream finalization reports a truncated tail.
- **OA-FEED-188** The release binary `oa-feed-work-check` reports the maximum service-turn wall time and exits
  nonzero above 1 s; the `ci` workflow runs it in release. It separately labels valid-capacity and malformed-input safety
  cases, accounts CRC refusals/skips as rejection rather than valid-frame loss, and checks defer/resume and
  compaction ownership exactly; its `#[test]` asserts only these deterministic checks, not wall time.
- **OA-FEED-189** Recorder startup inspects at most 16,384 directory entries when summing existing recording
  bytes; unrelated and zero-byte entries count toward the cap, and an excess entry returns an explicit error.
  `Recorder::open` accepts a directory of exactly 16,384 entries and refuses one of 16,385.
- **OA-FEED-190** The compatibility `FrameReader::push` and `next` use a work allowance sized to the reader's own
  buffer, so a large buffer never stalls silently: an 8 MiB buffer takes 6 MiB offered in one `push`, decodes it
  with `next`, and reports no work refusal.
- **OA-FEED-191** The live loop prints a stderr warning (not recorded output) once each time the work-deferral
  count reaches a power of two of 1,024 or more, and not at any other count.
- **OA-FEED-192** Opt-in measured retention requires at least 45 days, a nonzero operator-supplied measured peak
  byte rate per hour and a nonempty measurement source path/provenance string supplied with
  `--peak-rate-source`. Its checked storage cap is derived from the supplied rate and rounded-up retention hours;
  the CLI records the supplied value but does not itself verify that a measurement file exists or validate its
  measurement. No default measurement or guessed storage capacity is supplied. Legacy mode
  retains its existing fixed cap and never deletes recordings.
- **OA-FEED-193** Retention cleanup runs before the storage-cap decision and removes only canonical expired feed
  segments with a V2 owner marker bound to the segment device/inode and a matching closed receipt. The path and
  opened regular-file descriptor identities are checked before deletion; a replacement inode, unmarked file,
  malformed marker, non-regular file or symlink is preserved. The cleanup is bounded by the recorder's
  directory-entry limit. These sidecars are not cryptographic authentication: retention assumes the recording
  directory is not concurrently modified by an untrusted writer, and path-based unlink retains a narrow TOCTOU
  window against a concurrent same-directory replacement.
- **OA-FEED-194** The technician `recordings` query accepts a nonempty half-open UTC Unix-second range and lists
  regular requested-feed segments whose known closed interval overlaps the range, in path order. Open, unowned, or
  malformed-interval segments with a start before the range end remain visible as candidates with an unknown end;
  no end is fabricated. The query reports segment intervals, not per-frame coverage; replay remains a separate command.
- **OA-FEED-195** Measured-retention configuration refuses a window below 45 days, absent/zero measurement, empty
  source, arithmetic overflow, and conflicting explicit cap; its summary reports the exact configured retention,
  supplied rate, derived cap and source. On Linux, combining retention with `--sync-closed-segments` preserves
  file-then-directory sync ordering; a closed receipt is created only after both sync stages succeed.
- **OA-FEED-196** `oa-feed measure-rate` accepts at most 256 guarded regular raw-OAF files, with per-file and
  aggregate byte caps, and uses the production frame reader/sealed-window gate to aggregate only validated frame
  byte counts by receive-time UTC hour. It refuses gzip, damaged/truncated/unframed input and sealed-window drops,
  emits aggregate counts and first/last frame times without payloads or IDs, and discloses that edge buckets may be
  partial and capture continuity is unverified. Its observed sample peak is operator-supplied measurement input;
  it does not establish a future traffic maximum or continuous hourly coverage.
- **OA-FEED-197** In opt-in `--stop-on-recording-failure` mode, a cap, write, flush, or finalization failure latches the recording failure, stops further draining, and exits nonzero; the cap-triggering frame is included in lost-frame counts. The observer wrapper records the failure marker and prevents automatic reconnect after exit 75. A pipe ACK may precede local durable recording, so this does not claim exactly-once delivery, no data loss, or continuous capture completeness.
- **OA-DEF-001** Compresses to a raw RFC 1951 DEFLATE stream that the oa-zip inflater decodes to
  exactly the input, at levels 1 to 9 (others are clamped), for empty input, one byte, all-same
  bytes, random bytes and data at 32 KiB, 64 KiB and buffer-slide boundaries (each +-1).
- **OA-DEF-002** Uses maximum-length (258) matches and the maximum distance (32768); data that
  repeats a 32 KiB block compresses to about one copy, and a repeat just outside the window is
  still decoded correctly.
- **OA-DEF-003** The gzip writer emits an RFC 1952 member (no timestamp, no name) whose CRC-32
  and ISIZE are correct, writes the header even for empty input, and is reusable for further
  members with identical output.
- **OA-DEF-004** The system `gzip -t` and `gzip -dc` accept our output, including concatenated
  members, for all levels and for chunked writes.
- **OA-DEF-005** The oa-zip inflater decodes the system `gzip` output (levels 1, 6, 9) of the same
  inputs. The test requires the system `gzip`.
- **OA-DEF-006** Huffman codes are complete prefix codes of at most 15 bits (7 for the
  code-length code) for any frequencies, including those whose unlimited tree is deeper, and for
  zero or one used symbol.
- **OA-DEF-007** Incompressible input falls back to stored blocks, so output exceeds input by
  framing only (about 5 bytes per 64 KiB).
- **OA-DEF-008** Sync flush ends on a byte boundary with an empty stored block; the output cut
  there, closed with an empty final block, decodes (also in system `gzip`) to exactly the data
  written before the flush. A flush with no new input emits nothing.
- **OA-DEF-009** Every feed directory of the real SWIM sample (`OPENATCA_SCDS`, `*.msg`
  concatenated) round-trips at levels 1, 6 and 9; the test reports ratio and MB/s per level against
  `gzip -6` and `xz -6`, requires level 6 to be within 10% of `gzip -6` (release builds), reports
  level 6 speed against a 30 MB/s target with a warning below it. Verified by a data run, not in CI.
- **OA-DEF-010** Never panics and always round-trips for chunk sizes from 1 byte upward
  (1, 7, 258, 4097, ...), irregular chunking and interspersed flushes, empty writes, and finish
  or flush with nothing written.
- **OA-DEF-011** Output is a pure function of input, level and write boundaries (no clock, no
  randomness); a compressor is reusable after `finish` or `reset` with identical output, and
  allocates only in `new`.
- **OA-DEF-012** An error returned by the output closure is returned unchanged by `write`,
  `flush` and `finish`; the compressor works again after `reset`.

### SFDPS flight messages (oa-fixm)

- **OA-FIXM-001** Decodes a FIXM 3.0 + FAA NAS 3.0 `MessageCollection` of flight messages into one
  row per `message`, in document order, with source, centre, message time (Unix ms), GUFI,
  callsign, computer id, flight plan id, departure and arrival points, status, flight type,
  assigned and reported altitude, position and position time, ground speed, track velocity,
  aircraft type, route text, operator, beacon code, controlling and handoff units, runway
  times and sequence numbers; verified on hand-written messages of source types TH, HZ, FH, AH,
  OH, DH, CL, BA and LH.
- **OA-FIXM-002** Parses timestamps as strict ISO-8601 UTC (`Z` only, real calendar dates, no
  leap second, 1970 to 9999) to Unix milliseconds, GUFIs as strict UUIDs and decimals without
  rounding surprises; anything else is refused.
- **OA-FIXM-003** A field that is present but malformed is a counted field error: the row is kept,
  the field is absent and its bit is set in the row's error word, nothing is defaulted.
- **OA-FIXM-004** Altitudes are range-checked (-2,000 to 100,000 ft) and converted from their
  `uom`; an unknown or missing `uom` is a field error.
- **OA-FIXM-005** Positions are range-checked (latitude +-90, longitude +-180) and read as
  EPSG:4326 latitude then longitude only; any other reference system is a field error.
- **OA-FIXM-006** Ground speed and track velocity are converted from their `uom` to 0.1 knot and
  range-checked; the ground track is derived from the velocity components by a free function.
- **OA-FIXM-007** A message with a missing or invalid GUFI, a missing or invalid timestamp, a
  type other than `FlightMessageType`, or a second `flight` element is refused whole, counted
  by reason, and appends no row; neighbouring messages are unaffected.
- **OA-FIXM-008** `Events` has a stated row capacity and string-table capacity; a document that
  does not fit is refused with the rows and string table exactly as before, never partly
  appended (IF-R1).
- **OA-FIXM-009** Elements and attributes outside the structure seen in real data are counted per
  path in a bounded table (overflow is counted too); they are never errors, and only the
  topmost unknown element of a subtree is counted.
- **OA-FIXM-010** A document whose root is not a `MessageCollection` in the FAA NAS 3.0 namespace,
  one over the element limit, or an input that is not the parsed bytes, is refused with an
  error.
- **OA-FIXM-011** A single-valued field given twice in one message is a field error, not a silent
  first-wins.
- **OA-FIXM-012** The decoder never panics: every deletion, duplication, truncation and
  replacement of a byte of valid fixtures, and random multi-byte damage, give rows or an error,
  with every present column inside its model range.
- **OA-FIXM-013** A decoder is reusable: tables keep their construction-time capacity, no state
  leaks from one document to the next, including after a failed decode.
- **OA-FIXM-014** Every real SFDPS message in the local sample (`OPENATCA_SCDS`) decodes; the test
  reports messages, rows, rejections with reasons, field errors by field, top unknown paths,
  distinct GUFIs and callsigns, rows with a position and throughput (at least 20,000 messages/s in a
  release build). Verified by a data run, not in CI.
- **OA-FIXM-015** Route text is kept in the bounded string table, entity-decoded; a route longer
  than the limit, or empty, is a field error and takes no table space.
- **OA-FIXM-016** Field names, bits and display tables agree, and short codes read back as text.
- **OA-FIXM-017** A document with several messages gives one row per message, in order, and
  counts each message.
- **OA-FIXM-018** A decimal too large for the scaler (twelve integer digits at 1e-7, or a sum past `i64`) is
  refused, not wrapped: the position is a field error, counted, and a following message still decodes.
- **OA-FIXM-019** A message's `xsi:type` is read as a QName: its prefix is resolved with the namespaces
  in scope and the (namespace, local name) pair must be the NAS namespace and `FlightMessageType`
  (an undeclared prefix, or a foreign namespace, is `NotFlightMessage`). Namespace URIs compare
  by their expanded text, so an escaped spelling of a FIXM, NAS or XSI URI decodes like the plain one.
- **OA-FIXM-020** The row capacity needed and the undecoded total count only the children of the
  root that the decoder recognises as `message` elements; a foreign sibling counts for neither.
- **OA-FIXM-021** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-FIXM-022** The assigned altitude is decoded with its form as a state: `simple` and `vfrPlus` (the
  value in `assigned_ft`), `vfr` (no number and no `AssignedAlt` field), `block` (limits `above` to `below`; that `above` is the lower limit is read from the recording and is
  unconfirmed) and `altFixAlt` (altitude before and after a named fix; the meaning of the two is unconfirmed); the
  form is its own field and no number stands for VFR.
- **OA-FIXM-023** A doubled assigned-altitude form, a block with a limit missing or with `above` over `below`, and
  an altitude at a fix with the fix or a value missing or unreadable, are a counted field error on the form; the
  row is kept.
- **OA-FIXM-024** The interim altitude is a value, or `xsi:nil` (flag `FLAG_INTERIM_NIL`: ERAM states there is
  none); an absent element is neither, and an empty element without nil, a nil that is not a boolean and a doubled
  element are a field error.
- **OA-FIXM-025** The requested altitude is decoded as `simple`, `vfrPlus` or `vfr`, in its own columns, and a
  doubled or unreadable form is a field error; the `vfr` form is a known path.
- **OA-FIXM-026** The handoff `event` (initiation, acceptance, update, retraction, failure, take control) and the
  accepting unit are decoded; a handoff with no event has none; an event outside the six is a field error and
  the rest of the row is kept.
- **OA-FIXM-027** The ADS-B (Mode S) address of `aircraftDescription@aircraftAddress` is decoded as exactly six
  hexadecimal digits, not all zero; any other value is a field error.
- **OA-FIXM-028** Encoding is lossless for the explicitly supported `oa-fixm` event subset: eligible decoded
  rows round-trip without changed represented values, while malformed-field rows and forms with no
  unambiguous encoder representation are refused with a specific error; no partial XML document is returned.

### IWXXM METAR/SPECI initial subset (oa-iwxxm)

- **OA-IWXXM-001** The bounded shell decoder accepts the explicitly supported IWXXM 2025-2 METAR/SPECI
  fragment only under exact IWXXM 2025-2, AIXM 5.1.1 and GML 3.2 expanded names, preserving kind,
  status, permissible usage, station designator, automated-station flag,
  issue and observation times, exact supported temperature/QNH quantities, and a required but
  nillable `surfaceWind` property. Within a non-nil wind object, mean speed is required but nillable;
  mean direction is optional, as are variability and gust, with supported units/operators/nil reasons.
- **OA-IWXXM-002** An unsupported observation construct is refused visibly with a stable element
  context; unsupported wind variability extremes, supplementary hazards, and extensions are never
  silently omitted.
- **OA-IWXXM-003** Inputs exceeding the document/table/work/scalar bounds are refused, and malformed XML,
  timestamp, quantity units and decimal forms do not produce a normalized report. Inline property
  wrappers have exact child cardinality/order; selected element-only parents reject hidden text.
- **OA-IWXXM-004** Nil values and their reason strings remain distinct from numeric measurements, and a
  schema-permitted absent observation stays distinct from a nil observation. This subset supports the
  IWXXM/GML `nilReason` attribute form and refuses `xsi:nil` as unsupported. Temperatures outside
  -90 to +60 °C, a dewpoint above the air temperature, QNH outside 850 to 1100 hPa, negative wind speeds/gusts, and directions outside 0..360 degrees
  are refused. Timestamps use a declared positive-four-digit-year UTC-Z subset, converted to Unix
  milliseconds without fractional rounding; offsets, year zero, 24:00, leap-second `:60`, and
  sub-millisecond precision are refused. Only NORMAL, AMENDMENT and CORRECTION statuses are
  accepted. This limited decoder is not an XSD/Schematron validator and does not claim full edition
  conformance.

- **OA-IWXXM-005** The bounded METAR/SPECI projection retains supported prevailing and minimum
  visibility, runway visual range, present/recent-weather code URIs, cloud layers, wind-shear
  runway designators, and trend groups as typed values. The bounded TAF projection retains its
  valid period, base group, and BECOMING, TEMPORARY_FLUCTUATIONS, FROM, and PROBABILITY_30/40
  change groups as typed forecast values; the IWXXM FROM group carries the documented TAC FM
  interval semantics. One base and at most five change groups are accepted. Cancellation reports
  and unsupported forecast elements refuse with stable element context. Every file in the official
  WMO IWXXM v2025-2 `IWXXM/examples/` listing is byte-pinned and has a tested outcome: supported
  METAR/SPECI/TAF values decode, while collection wrappers, translation-failed reports, and the
  cancellation report refuse with named context. Probability-group and wind-shear examples are
  schema-derived synthetic fixtures, not separate official examples. See the source manifest for
  URLs, byte lengths, SHA-256 values, and outcomes. This is a partial profile, not general IWXXM
  conformance.

- **OA-IWXXM-006** The encoder emits deterministic, XML-escaped, size-bounded IWXXM 2025-2
  METAR/SPECI documents from the supported normalized report model. Encoding followed by this
  decoder preserves every represented value; unsupported report kinds and model states that
  cannot be represented are refused rather than defaulted or omitted; in particular, trend
  `FROM` is refused because it is absent from the pinned encoder change-indicator enumeration.
  Tests check the finite emitted profile against pinned WMO v2025-2, AIXM 5.1.1, and GML 3.2 XSD bytes:
  expanded namespace URIs, declared elements, emitted child ordering/cardinality, required
  attributes, generated-ID uniqueness, station/runway designator restrictions, and supported
  measured-unit checks. Product-level physical-domain bounds are enforced separately from the XSD
  simple-type checks. This is not a general XSD validator, full imported-type validation, or
  Schematron validation; see the schema source manifest for the exact schema closure and limits.
- **OA-IWXXM-007** QNH outside 850 to 1100 hPa, a temperature outside -90 to +60 °C, and a dewpoint
  above the air temperature are refused as invalid values, by the decoder and by the encoder's
  validation alike. A nil value is not compared.

### TBFM metering publication (oa-tbfm)

Built on the survey in `docs/TBFM_SURVEY.md` (12,760 real messages, 20 centres).

- **OA-TBFM-001** Times are parsed from strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS`, an optional
  fraction of one to three digits, `Z`) to exact Unix milliseconds, including leap days, the
  century rules and the year range 1970 to 9999.
- **OA-TBFM-002** A timestamp that is not exactly that form is refused with its own error:
  wrong shape (offsets, lower case, spaces, date only, compact form, trailing bytes), a
  non-digit, a fraction of more than three digits, or a value out of range (month, day of
  month, hour, minute, second `:60`, year before 1970).
- **OA-TBFM-003** The output is a caller-owned struct-of-arrays with a stated capacity, one
  `Vec` per column sharing an index, reserved once; rows round-trip through the columns, a push
  at capacity writes nothing and says so, and the staged row keeps its budgeted size
  (RULESET A3, A7, C2).
- **OA-TBFM-004** A `flt` section becomes one row with the flight identity (`aid`, `apt`,
  `dap`, `gufi`, `cid`, `tmaId`), the envelope and message fields, and the flight-plan fields
  (status, type, engine, beacon code, speed, altitudes, runways, coordination fix and times);
  the repeats of `aid`, `apt` and `dap` inside `flt` must agree with the `air` attributes or
  fill an attribute `air` lacks, and a disagreement is refused. The route and crossing text
  fields are known and not stored.
- **OA-TBFM-005** An `mrp` section becomes one row with its own `mrpType` and the meter route
  names: TRACON, meter fix, delay and scheduling fixes, the four arcs, gate, runway,
  configuration, category and scenario.
- **OA-TBFM-006** Each `eta` and `sta` section becomes one row, and each time is filed under its
  place (delay fix, scheduling fix, meter fix, the four arcs, runway) in the `eta_ms` or
  `sta_ms` column for that place; several `eta` or `mrp` sections in one `air` are several
  rows.
- **OA-TBFM-007** The `sch` flags (`man`, `rfz`, `sfz`, `sus`) are stored as two bits each:
  absent, `NO`, `YES`; any other word is refused.
- **OA-TBFM-008** Every message is classified: `air` (flight data), adaptation, control, other,
  empty, and the `mis` heartbeat and sync markers; non-flight kinds produce no rows and are
  counted, and the centre and envelope time are reported for all of them.
- **OA-TBFM-009** A flight (see OA-TBFM-019) is accepted whole or not at all; a wrong root or
  namespace, an XML error or a capacity overrun leaves the caller's rows exactly as they were,
  and a refused field carries the byte offset of its element or attribute value.
- **OA-TBFM-010** Every field has its own refusal: a missing required attribute (`envSrce`,
  `envTime`, `msgTime`, `msgId`, `tmaId`, `aid`, `airType`), a name longer than its column, a
  character outside printable ASCII, a malformed number, transponder code, centre or time, a
  word outside the vocabulary, a field twice in one element, a value element with children or
  with text in several nodes; each is reported with the field and the reason. An element sent
  empty is not an error: it is recorded in the row's `cleared` mask.
- **OA-TBFM-011** Reaching the row capacity is the reject reason `capacity`, never a
  reallocation or a partial message, and rows already held count against it.
- **OA-TBFM-012** Unknown elements (a whole subtree counts once), unknown attributes and
  elements outside the TBFM namespace are counted and do not affect the rows or the decision to
  accept; namespace declarations and `targetNamespace` are not counted; known elements that
  are deliberately not stored are counted separately; statistics add both up over accepted
  messages and count rejects by reason and by field.
- **OA-TBFM-013** The decoder never panics: every truncation, deletion, insertion and
  replacement of each byte of a message with every section kind, and seeded random
  corruption, give either rows or an error, and a refused message leaves every column the same
  length as before.
- **OA-TBFM-014** Character references and CDATA are decoded before a value is validated, an
  attribute value is normalised as XML requires, and a decoded value longer than the 64-byte
  working buffer is refused as too long.
- **OA-TBFM-015** After construction decoding does not grow any column or any parser table,
  across accepted messages, refused messages and capacity overruns.
- **OA-TBFM-016** Every message of the real TBFM sample (`OPENATCA_SCDS`, directories named `tbfm*`)
  decodes with no reject and no unknown path; the test reports messages, rows and rejects by reason,
  field errors by field, distinct flights, GUFIs, airports and meter fixes, and throughput, which
  must be at least 20,000 messages per second (parse and decode, one thread, release builds).
  Verified by a data run, not in CI.
- **OA-TBFM-017** Against an airspace snapshot of one ARTCC (`OPENATCA_SNAPSHOT`) the real rows'
  meter fixes and airports are resolved to model points, and the distinct identifiers and rows that
  resolve are reported for all centres and for the model's own centre. Verified by a data run, not
  in CI.
- **OA-TBFM-018** The cross-check resolves a meter fix to a model fix, navaid or terminal
  waypoint and an airport to a model airport by its identifier or alternate identifier (never
  to a runway threshold), counts distinct identifiers and rows per role and per scope (all
  centres, the model's own centre) and lists the identifiers that do not resolve.
- **OA-TBFM-019** A flight is decoded all or nothing, not the message: an `air` with a refused field
  is rolled back (rows and counters) and counted with its field and reason (`rejected`,
  `first_reject`, per field and per reason), its sibling flights are kept, and a `tma` with bad
  attributes goes the same way; a bad envelope, a wrong root, an XML error and a capacity overrun
  still refuse the whole message. An `air` with no section is refused as a missing `airType`.
  Statistics and the replay pipeline count the refused flights.
- **OA-TBFM-020** `spd` carries its unit with the value (`spd_unit`: none, knots, Mach, unknown), read
  from the value's form because the feed has no marker: `ddd.d` is knots, `d.dd` is Mach (all
  jets in the recorded sample), any other form is stored with the unknown unit and counted
  (`unknown_units`); units are never mixed in a column without it.
- **OA-TBFM-021** A schedule flag with a word other than `YES` or `NO` keeps the flight, stores the flag
  as unknown and is counted (`unknown_words`); an unknown change type still refuses the flight.
  `msgId` (ten digits) is stored as `u64`.
- **OA-TBFM-022** Values are trimmed of outer whitespace; the site-adapted labels (`gat`, `cfg`, `scn`,
  `cat`) may hold interior spaces (printable ASCII), identifiers and fixes may not. The TBFM schema
  is not in the repository, so that labels allow spaces is a decision, not a confirmed rule.
- **OA-TBFM-023** Text split by a comment or CDATA section is joined before validation, and the 64-byte
  working bound applies to the total.
- **OA-TBFM-024** A namespace URI written with a character reference compares as its expanded text, so the message is
  not refused as foreign.
- **OA-TBFM-025** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-TBFM-026** Metering state is held per meter fix, up to four fixes per flight: fix, ETA, STA,
  the message time of each, runway and the frozen flag. A section without a fix name applies to no
  fix and is counted as `metering_fix_unknown`; a fifth fix is counted as `metering_overflow` and
  overwrites nothing. The replay hash writes the fixes in name order.
- **OA-TBFM-027** A TBFM row whose callsign contradicts the held flight's applies none of its metering
  and is counted as a conflict and in `conflict_refused`; a row carrying identity only applies as before.
- **OA-TBFM-028** An unknown frozen word sets the fix's frozen-unknown bit and clears its frozen bit
  until a later `YES` or `NO`. An empty ETA or STA element clears that fix's value and its message
  time, counted as `metering_cleared`.

### TFMS data service (oa-tfms)

Built on the survey in `docs/TFMS_SURVEY.md` (4,237 real documents, flight data, flow
information and feed status). Decision: the decoder follows the oa-fixm and oa-tbfm pattern; flow
messages are a separate row type; the TFMS `gufi` is linked to the SFDPS plan identifier, not to
the SFDPS `gufi` (they are different kinds of value, survey).

- **OA-TFMS-001** Times are parsed from strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS`, an optional
  fraction of one to nine digits, `Z`) into Unix milliseconds (`i64`); any other shape, digit,
  fraction or range is refused with its own error.
- **OA-TFMS-002** Scalar fields have strict parsers: names (bounded, upper-case letters, digits
  and a few separators), unsigned integers, altitudes (hundreds of feet with an optional letter),
  decimal and degrees-minutes-seconds angles to 1e-7 degree, booleans, vocabularies and whole
  words; each refuses anything else.
- **OA-TFMS-003** Rows are caller-owned structs of arrays with a stated capacity and exact size
  guards; every value has an explicit absent form (`NO_TIME`, `NO_NUM`, `NO_COORD`, `NO_STR`, a
  zero code or a zero name).
- **OA-TFMS-004** Every flight message becomes one row whose identity (message kind, trigger,
  aircraft identification, flight reference, GUFI, departure and arrival, source facility and
  time, computer id, categories) comes from the message attributes and the qualified aircraft
  identifier, which must agree; an unknown message type is a row of kind `other`.
- **OA-TFMS-005** Positions (degrees-minutes-seconds and decimal), time at position, altitudes
  in feet, speeds and the next position are stored as fixed point in 1e-7 degree, feet and knots.
- **OA-TFMS-006** Estimated, actual, scheduled, proposed and metered times with their types,
  fixes with times, coordination, boundary crossing, departure and arrival, the airline's
  out/off/on/in, runway and gate times and the original times are stored as Unix ms.
- **OA-TFMS-007** Route text is kept in the bounded string table, entity-decoded, with the legacy
  format preferred over the element text in either order, and with remarks and the departure and
  arrival procedure names.
- **OA-TFMS-008** A traffic management initiative flight list becomes one flight row per entry,
  with the entry's status, update type and time, FCA identifier and the number of `fxaFlight`
  elements; the message's own time and facility go to every entry.
- **OA-TFMS-009** Restrictions, advisories, FCA/FEA definitions and airport configurations become
  flow rows with program type, scope, element, start, end, rates, identifiers and text; the
  program of an advisory is read from whole words of its title and a cancellation is flagged.
- **OA-TFMS-010** The identity attributes of a message and the identity in its body must agree
  (refused as inconsistent otherwise); the aircraft identification, flight reference, source
  time and message type are required.
- **OA-TFMS-011** Every field has its own refusal naming the field and the kind (missing, too
  long, bad character, format, time, vocabulary, range, duplicate, inconsistent, not a leaf,
  text), with the offset of the value.
- **OA-TFMS-012** A message is accepted whole or not at all (OA-TFMS-023); a capacity
  overrun or a text-table overrun leaves the caller's rows and text table exactly
  as they were before the document.
- **OA-TFMS-013** A document that is not well-formed, whose root is not `tfmDataService` in the
  service namespace, or whose content is refused is rejected with a reason; status documents,
  empty documents and mixed documents are classified.
- **OA-TFMS-014** Capacity of flight rows, flow rows and text bytes is stated and never exceeded;
  reaching it is a reject reason, never a growth; after construction no column or table grows.
- **OA-TFMS-015** Unknown elements (a whole subtree counts once), unknown attributes and unknown
  namespaces are counted, not errors, and elements are matched by namespace and local name
  whatever the prefix; known elements that are deliberately not stored are counted separately.
- **OA-TFMS-016** The decoder never panics: every truncation, byte replacement, deletion and
  insertion of flight and flow documents is decoded or refused, and the columns stay
  consistent.
- **OA-TFMS-017** Every message of the real TFMS sample (`OPENATCA_SCDS`, directories named `tfms*`)
  decodes with no reject and no unknown path; the test reports messages, rows by type, rejects by
  reason, field errors by field, distinct flights and throughput, which must be at least 20,000
  messages per second (parse and decode, one thread, release builds). Verified by a data run, not in
  CI.
- **OA-TFMS-018** Against the real SFDPS sample, TFMS flights are linked by GUFI and the overlap is
  reported as found; no TFMS GUFI equals an SFDPS GUFI and the two matching routes never name
  different flights. Verified by a data run, not in CI.
- **OA-TFMS-019** Counters over many documents (accepted, messages, rows by kind, rejects by
  reason, field errors by field, unknown and ignored paths) are folded by a free function.
- **OA-TFMS-020** The linkage matches a TFMS flight to the SFDPS flights by its GUFI (equal to
  the SFDPS flight plan identifier) and, when it has no GUFI, by aircraft identification plus
  departure plus arrival, and cross-checks flights found both ways.
- **OA-TFMS-021** The linkage report counts, as found, the flights with and without a GUFI,
  UUID-shaped GUFIs, keys that name more than one SFDPS flight and empty inputs.
- **OA-TFMS-022** The default capacities and the vocabulary tables agree with the codes.
- **OA-TFMS-023** A refused field refuses its message, not the document: the message (or TMI flight list
  entry) is rolled back with the text table and counters, counted with its field and reason, and
  its siblings are kept; only an unreadable document or a capacity overrun is refused whole.
- **OA-TFMS-024** A word outside a vocabulary (trigger, status, categories, time types, program, scope,
  true/false flags) keeps the message with the column marked unknown (`UNKNOWN_WORD`,
  `flag::UNKNOWN`) and counted; the direction of a position still refuses the message.
- **OA-TFMS-025** Ten-digit identifiers (`flightRef`, restriction id, reference id, number) are `u64`; eleven
  digits are refused. The replay tables key on them and hash ordinary values as before.
- **OA-TFMS-026** Text split by a comment or CDATA section is joined, for values and for the text table,
  with the size bounds applied to the total.
- **OA-TFMS-027** A speed is stored in thousandths with its unit (`speed_unit`, `tas_unit`: none, knots, Mach,
  unknown): a whole number, `ddd.d` and `Nddddd` are knots, `d.dd` and `Mddd` are Mach; any other shape of
  digits, `.`, `M` and `N` is kept with unit unknown (the value when it reads as a number) and counted
  (`unknown_units`), and the message is kept; a byte that is none of those refuses the message as before.
- **OA-TFMS-028** Whether a message carried a flight reference is its own flag (`flag::FLIGHT_REF`), so a reference
  of 0 ("0000000000") is told from none; the linkage counts a row without one in `tfms_rows_without_ref` and
  treats it as a flight of its own, never as part of the flight whose reference is 0.
- **OA-TFMS-029** A namespace URI written with a character reference compares as its expanded text, so the message is
  not refused as foreign.
- **OA-TFMS-030** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-TFMS-031** A link made by acid, departure and arrival is re-checked on every row once the TFMS
  flight holds a GUFI: a GUFI naming the linked flight makes it an identifier link; one naming another
  flight, or a linked flight holding a different plan identifier, drops it, counted as
  `link_text_disagree`. The report prints links by identifier and by text.
- **OA-TFMS-032** A row that replaces an estimated or actual time sets that time's type and estimate
  flag from the row, or clears them when the row carries none.
- **OA-TFMS-033** A TFMS or TBFM row whose source time is more than 300 s after the replay frame is
  refused before any flight is touched and counted as `source_time_future`; 300 s is accepted.
- **OA-TFMS-034** Unknown words, units and paths from the TFMS and TBFM decoders are counted with the
  replay errors and printed on the errors line. Ignored paths are printed there too but do not make a
  run partial.

## M1 — Controller display

### Display list, projection, font, rasterizer (oa-display)

- **OA-DSP-001** The display list is a flat struct-of-arrays list of line, polyline (a span of a
  shared vertex array), filled rectangle, circle outline and text primitives. Every primitive
  carries a palette index and a layer, coordinates are `i32` in 1/16 pixel, and a colour index,
  layer, text size or circle radius out of range is refused.
- **OA-DSP-002** Capacity is fixed at creation. A push to a full table returns an error naming the
  table and its capacity and marks the list faulted; a faulted list is never drawn.
- **OA-DSP-003** Clearing a list for the next frame keeps every capacity, so building frames does
  not allocate in the list.
- **OA-DSP-004** The projection puts the centre at the middle of the screen with north up and
  east right, and projecting then unprojecting a screen position, or the reverse, returns it to
  within 1/16 pixel (and the position to within 1e-7 degree plus that quantum).
- **OA-DSP-005** The distance from the centre drawn on screen is within 0.15 % of the WGS-84
  geodesic (oa-geo) out to 400 NM at centres from the equator to 65 N, and bearings are true to
  0.3 degree.
- **OA-DSP-006** The projection refuses a centre off the globe, a range outside 0.05 to 20000 NM,
  a zero-size screen, the absent-position sentinel and positions off the globe, and saturates a
  far projected point instead of overflowing; ring radii are true ground distances.
- **OA-DSP-007** The stroke font has every character of A to Z, 0 to 9 and ` .,/-+:()*#` with the
  up and down arrows and `<` `>`, sorted for lookup, with every stroke on the 5 by 8 grid; lowercase folds to
  capitals and an unknown character draws a crossed box.
- **OA-DSP-008** The easily confused characters 0 and O, 1 and I, 5 and S, 8 and B, and 2 and Z
  differ in at least 4 cells of the glyph grid, other close neighbours in at least 3, and no two
  glyphs are identical.
- **OA-DSP-009** The rasterizer clips every primitive to the buffer exactly: a clipped line, circle
  and rectangle equal the part inside the buffer of the unclipped drawing; lines entirely outside,
  crossing each edge and on each corner behave correctly; nothing is written outside the visible
  pixels, however extreme the coordinates; and a line is the same whichever end comes first.
- **OA-DSP-010** The rasterizer is integer only and deterministic: the frame depends only on the
  list and the frame geometry, not on what the buffer held before or on the stride.
- **OA-DSP-011** A deterministic sweep of random primitives, including `i32` extremes, every size
  and alignment, odd strings and many buffer geometries, never panics, writes only palette colours
  to visible pixels, writes nothing else, and gives the same hashes on a second run.
- **OA-DSP-012** Small fixed scenes (a line fan with rectangle, circle and polyline; every glyph
  class at several sizes and alignments; layers with clipping; a hand-built airspace map) render
  to pinned SHA-256 hashes.
- **OA-DSP-013** The frame hash is the SHA-256 of the visible pixels in row order, independent of
  stride, and changes with any pixel; an unusable frame geometry or short buffer is refused.
- **OA-DSP-014** A faulted list, or a list whose columns, indexes, spans or text were edited into
  an inconsistent state, is refused before any pixel is written.
- **OA-DSP-015** Text is anchored left, centre or right at the top of its capitals, and its
  extent is the glyph grid scaled by the size.
- **OA-DSP-016** Every foreground palette colour has at least 4.5:1 contrast on the background,
  and no two data colours come within 55 (of 255) of each other in plain RGB or as seen with
  protanopia, deuteranopia or tritanopia.
- **OA-DSP-017** The airspace map draws ARTCC HIGH and LOW boundaries (closed, in distinct
  colours and layers), airway legs, fixes, navaids and airports as distinct symbols, labels below
  configurable range thresholds, range rings at their true radius with labels, and a legend naming
  the facility, cycles, range, ring spacing and both strata.
- **OA-DSP-018** A scene that overflows any table fails with an error naming it, leaves the list
  faulted and is never drawn, and the capacities computed from the model hold at every range and
  centre including the poles and the antimeridian.
- **OA-DSP-019** The same model and view give the same list and the same bytes however many
  frames come between, and a frame never changes the list's capacity.
- **OA-DSP-020** The PPM writer emits P6 with RGB order, no row padding, and an error, not a
  panic, for a short buffer.
- **OA-DSP-021** A real ZAU snapshot (`OPENATCA_SNAPSHOT`) renders, every frame has the same hash,
  and the time per frame at 1920 by 1080 is reported. Verified by a data run, not in CI.
- **OA-DSP-022** `oa-scope render` draws a snapshot to a PPM and reports the frame's SHA-256, and
  a malformed command line is a usage error naming the problem.
- **OA-DSP-023** Points and legs the map cannot place are counted and said on the screen in the
  alert colour, never dropped silently. A leg that ends at a published border crossing is
  expected data, not an unplaced one (see OA-DSP-027).
- **OA-DSP-024** Lines and polylines are 1 or 2 pixels wide (another width is refused). A 2 pixel
  line is the Bresenham line plus a copy one pixel along its minor axis, deterministic, the same
  whichever end is first, clipped like any line, and pinned by a golden hash.
- **OA-DSP-025** The map hides detail by default and says so. Every layer (own boundary, neighbour
  boundaries, high airways J and Q, low airways V and T, VOR-class navaids, airports, fixes,
  labels, rings) can be switched off. Every range threshold keys on the display range (the zoom,
  nautical miles from the centre to the nearest edge of the map area), never on a symbol's
  distance from the centre, and each is configurable. Defaults: fixes and labels of fixes, minor
  navaids and other airports at a range of 40 NM or less; terminal waypoints 20 NM or less;
  runway thresholds and localizers 15 NM or less; airports without a coded instrument procedure
  and NDB, DME and TACAN 40 NM or less; VOR, VORTAC and VOR-DME and airports with a coded
  instrument procedure always, with their labels out to 100 NM. A `HIDDEN:` legend line names
  everything left out by a layer switch or a threshold at the current range.
- **OA-DSP-026** The own facility's boundary is drawn 2 pixels wide in its stratum colour;
  neighbouring facilities' boundaries are 1 pixel wide in a dimmer colour under it.
- **OA-DSP-027** The alert colour is used only for conditions that need attention, never for
  expected data. Legs ending at border crossings (unresolved role BORDER_CROSSING) are reported in
  the normal text colour as a count; the alert colour appears only when points, legs or edges are
  genuinely unplaced.
- **OA-DSP-028** The legend sits in a fixed strip at the top of the screen that the projection
  excludes from its map area, so the legend never hides map data and the range circle fits below
  it; legend rows stay inside the strip and do not overlap.
- **OA-DSP-029** Each range ring is labelled where it crosses the 45 degree north-east diagonal
  from the centre, and no two ring labels overlap at any ring spacing or screen size.
- **OA-DSP-030** Positions outside a latitude and longitude box around the view are rejected
  before projection, and the box never changes the picture: the list is identical with and
  without it, including near the antimeridian.
- **OA-DSP-031** The frame hash is computed only on request (`--hash`, or in tests), not on every
  frame; the command line takes `--hide` and the range thresholds, and a bad layer name is a usage
  error.
- **OA-DSP-032** Labels are placed deterministically with collision culling. Candidates are sorted
  by priority (VOR-class navaids, airports with instrument procedures, other airports, fixes and
  minor navaids, terminal waypoints), then ident, then position, then table row. Each takes the
  first of four fixed offsets (north-east, south-east, north-west, south-west of its symbol) that
  overlaps no placed label, ring label, the legend strip or the screen edge; otherwise it is
  dropped and counted, and the legend shows `LABELS DROPPED: N` in the normal colour. Placement
  uses a fixed-capacity grid of cells with a bounded list each, allocated once; a full cell drops
  the label and counts it. No two drawn labels overlap, a label is dropped only where every offset
  is taken by a label of equal or higher priority, and the result does not depend on point order.
- **OA-DSP-033** A view whose projection constants are not finite (a centre at either pole) is refused
  with the typed `BadView`; a view one count of 1e-7 degree from a pole is accepted, with finite constants,
  and projects its centre and nearby points on the screen.
- **OA-DSP-034** A legend text that runs past the right edge of a narrow screen (down to the 64-pixel minimum)
  is marked there with a two-pixel bar in the text colour and counted (`legend_cut`), and the command line prints the whole
  legend, so the cycles, range and HIDDEN list are never cut without notice. A wide enough screen prints
  nothing extra (the default HIDDEN line already runs past 800 pixels). The legend stays in its fixed strip (it is marked, not wrapped).
- **OA-DSP-035** A command-line number of `oa-scope render` (centre, range, thresholds) that is NaN, infinite,
  or for the range outside 0.05 to 20000 NM is a usage error when it is parsed, not a value passed on to the view.
- **OA-DSP-036** A list, scene or scratch whose size is derived from the model or the screen is checked in
  128-bit arithmetic against a named display limit before anything is allocated: `MAX_LIST_ROWS` (2^24 rows per
  table), `MAX_LIST_TEXT_BYTES` (2^26) and `MAX_GRID_BOXES` (2^22 label boxes). A request above it is
  `DisplayError::TooLarge`, not an allocation.
- **OA-DSP-037** `build_scene` refuses a view whose range thresholds are NaN, infinite or negative, or whose
  projection has a non-finite constant or an empty screen, with `DisplayError::BadView`.
- **OA-DSP-038** Live traffic enters the display as plain data: one displayed target (position, ground track and
  speed, altitude if known, address, callsign, coasting and uncertain flags, the age of the last reacquisition,
  the 95% radius in metres, a bounded history) and a fixed-capacity set of them per frame. The display crate does
  not depend on the tracker. A style with a leader outside 0 to 30 minutes, a trail above 16 positions, or a
  capacity above 2^20 targets is refused, and nothing is allocated for it.
- **OA-DSP-039** Each target state has its own drawing, never colour alone: a tracking target is an 8 px square with a
  centre dot; coasting adds an X through the symbol and the data block tag `CST`; uncertain is a 12 px diamond with
  its 95% radius drawn as a circle of true scale and the tag `UNC`; a track reacquired within the configured seconds
  has a 9 px circle in the alert colour and the tag `REACQ`. Flags map to symbols exactly as the table in the
  `traffic` module says.
- **OA-DSP-040** Each target has a velocity leader along its ground track as long as it flies in the configured
  minutes (default 1; none without a velocity), a history trail of the last N positions (default 5) as small dots
  in the dim colour, and a data block at a fixed offset: callsign (the hex address without one), altitude in hundreds
  of feet and ground speed in knots over ten, each rounded to the nearest, `---` or `--` when absent, then the state
  tags. An emergency code is shown at every block detail (OA-DSP-084). A target whose display policy is symbol-only has no data block, and a frame is not refused
  for it; any other target without a block refuses the frame. Data blocks do not yet avoid one another (LS-401, M8).
- **OA-DSP-041** A target set at capacity refuses the target, counts it and returns a typed error; it never truncates
  silently, and the frame shows `TARGETS NOT DRAWN: N` in the alert colour. Targets off the map area or under the
  legend strip are counted as off screen, not as refused. The traffic tables are sized for the set's capacity and a
  frame allocates nothing in the list.
- **OA-DSP-042** The traffic of a frame is a pure function of the set, the projection and the style: the same
  input gives the same display list and the same frame hash, and a synthetic scene has a golden hash.
- **OA-DSP-043** The shell (`oa-scope-replay`, which links the tracker; the display crate does not) converts tracker
  rows into targets: the newest row at or before the frame's time, none from a track silent for more than 3 s, ground
  speed and track from the velocity (no track under 1 knot), the altitude only with the altitude flag, the
  coasting and uncertain flags, the radius from the covariance, history rows a fixed step apart, the reacquired age
  from the newest flagged row inside the window, the newest callsign heard at or before the time (never a later one).
  Targets off the map are kept out of the set so they cannot use its capacity.
- **OA-DSP-044** `oa-scope-replay` runs the tracker over an ADS-B clip from a warm-up before a start time and writes one
  PPM per step with a `hashes.txt` of `frame_index time sha256` lines. The same inputs give the same hashes, with
  or without the images; a frame does not depend on earlier frames. A bad number, time or step is a usage error and
  a window without reports is a plain failure.
- **OA-DSP-045** Traffic layers draw above the map and below the legend strip's backdrop, so the legend is never covered
  by a target.
- **OA-DSP-046** The traffic target set holds only valid targets, and every part it cannot draw is
  counted.
  - **Entry.** The columns are private, and the only way in is the push. It refuses:
    - a position or history position off the globe;
    - a trail longer than 16;
    - unknown flag bits.
    A refusal is counted and shown on the frame as `TARGETS MALFORMED: N`, as `TARGETS NOT DRAWN: N`
    is for a full set. Nothing is defaulted for a missing column.
  - **Parts not drawn** are counted by reason:
    - a track outside [0, 3600);
    - a leader or 95% circle that cannot be placed;
    - a history dot that does not project;
    - a text that does not fit.
    The loss total names each.
  - **Off the globe versus off the map.** A position is validated before it can count as off the map.
    Off the globe, or not projectable, is loss. Off the map is not.
  - **Tags.**
    - `R95?`: uncertain, with no usable 95% radius.
    - `CS?` with the hex address: two callsigns at one instant.
  - **Altitude.** An altitude the data block cannot hold is written `999+` or `-99-` and counted,
    never shown as a flight level.
  - **Size.** `Target` is 164 bytes, checked by a size guard.
- **OA-DSP-047** The scope replay shows tracker rows as stored, and states how many it drew.
  - **Frame stamp.** The bottom right reads `CURRENT POSITIONS N / DRAWN M`.
    - N counts the latest fresh row with a valid position for each address, before map filtering.
      It includes rows off the map and rows the target set refused.
    - M counts the symbols drawn.
    - N is the display's input, not a facility traffic total.
  - **Store.**
    - Rows are stored per address as plain columns.
    - Columns of different lengths are an error before any row is read.
    - A row with a missing column is refused and counted. Rows before the window are counted as
      such, not as loss.
    - **Capacities:** 2^17 addresses, 2^18 rows per address, 2^24 rows in all. A row over a capacity
      is refused and counted. The total is checked from the declared sizes before any row is stored;
      an excess aborts the run before the first frame.
    - The shell builds the store once per drain. The core reads it without allocating, with a fixed
      number of binary searches per address and frame.
    - Rows of one address at one time keep the tracker's order, and the later one wins.
  - **Values that do not fit** are counted and shown as unknown or clamped, never dropped:
    - a velocity that is not a number is unknown;
    - an altitude beyond `i32` feet is clamped;
    - an altitude marked present that is not a number is absent;
    - a speed beyond the field shows its largest value;
    - a 95% radius that is not a finite `f32` is unknown.
  - **Values that are refused or dropped:**
    - a history dot off the globe is dropped and counted, and the target stays;
    - a reacquired window that could equal the absent age is refused;
    - time differences beyond `i64` are older than any window;
    - an overflow in the history lookup is counted.
  - **Size.** A stored `Row` is 32 bytes, checked by a size guard.
- **OA-DSP-048** Callsigns are the newest heard at or before the frame's time, never a later one. Two different
  callsigns for one address at one instant are a conflict, reported as such and the same whatever order the reports
  came in; the conflict stands until the next report with a callsign. Callsign inputs of different lengths are an
  error.
- **OA-DSP-049** `--start` is parsed with integer arithmetic only: Unix seconds (digits, and a point with up to nine
  more) or `YYYY-MM-DDTHH:MM:SS[.fffffffff]Z` with fields of fixed width, a year from 1970 to 2261 (the last whole year
  an `i64` of nanoseconds holds), a day the month has (leap years included), no leap second. A time that does not fit
  is refused with a usage error and never saturated; fractional nanoseconds are kept exactly. Durations and steps use
  the same integer parser.
- **OA-DSP-050** `oa-scope-replay` refuses an `--out-dir` that is not empty unless `--overwrite` is given, which deletes
  only the files the tool writes (`frame-NNNN.ppm` and `hashes.txt`) before the run writes its own.
- **OA-DSP-051** `oa-scope-replay` ends with a report of everything it excluded or lost, each reason
  on its own with its denominator.
  - **Exit codes.**
    - 0: success.
    - 1: a failure.
    - 2: a usage error, including a duration that is not a multiple of the step.
    - 3: work was lost. The output is still written. `--allow-loss` accepts the loss.
  - **Loss** is work the run was asked to do and did not do:
    - damaged clip frames, undecodable payloads, and reject frames;
    - tracker output overflow;
    - valid measurements the tracker could not use (no slot, a numerical failure);
    - rows the store refused;
    - addresses that could not be put in time order;
    - targets the display refused;
    - positions off the globe, or positions that do not project;
    - any part of a target that could not be drawn (a leader, a circle or a circle drawn too
      small, a history dot, a text), a clipped stamp, and history dots dropped as off the globe.
  - **Not loss.** These are cases where the input was wrong and was refused, or the screen shows the
    result:
    - ADS-B positions removed as invalid (low-quality positions are tracked, not removed);
    - invalid records and measurements;
    - jump rejections;
    - status frames;
    - data outside the window;
    - ended tracks;
    - targets off the map;
    - empty callsigns;
    - callsign conflicts (`CS?`);
    - values shown as clamped or unknown, and altitudes written `999+` or `-99-`.
- **OA-DSP-052** A full traffic frame allocates nothing after the tables are built: the rows to targets conversion, the
  traffic drawing over a full set (every target state, refusals at capacity, a malformed target) and the whole frame
  chain (a non-empty airspace map, traffic, stamp, pixels and the frame hash) run under the counting allocator of `validation/oa-alloc-check`
  (window `display_window`) with zero allocations (the set is refilled, with its refusals and a malformed target, inside the measured window), a positive control for each allocation call and a negative control that injects one.
- **OA-DSP-053** The display API accepts exactly 2^26 pixels (8192 by 8192, 16384 by 4096 and 65536 by 1024 alike)
  through `check_frame`, `scratch_for`, `build_scene` and `rasterize`, and refuses the smallest larger product
  (65536 by 1025) at each before writing pixels; it refuses frame/list combinations whose conservative preflight
  work charge, including repeated polyline/text span visits and the tested maximum glyph stroke count, exceeds
  `MAX_RENDER_WORK` (a charge equal to it is accepted, one more is refused); a smaller retry succeeds.
- **OA-DSP-054** `build_scene` precharges, against `MAX_SCENE_WORK` and before clearing the destination list, table scans,
  per-boundary-span subdivision (including overlapping and zero-length spans), airway-leg subdivision, the point-label
  sort (the in-crate bottom-up merge sort's bound of n * ceil(log2 n) comparisons, 0 for n <= 1, each costing the longest identifier plus 4, not the string pool) and label-grid slot inspections; each term moves the
  bound by its own cost, a charge equal to the limit is accepted and one more is refused, over-limit work leaves the previous
  complete list intact, and a valid retry succeeds.
- **OA-DSP-055** `scratch_for` refuses a display profile above `MAX_SCENE_PIXELS` before allocating grid storage, while preserving the earlier `MAX_GRID_BOXES` refusal precedence; a profile within the limit succeeds.
- **OA-DSP-056** The raster text stroke-work ceiling equals the largest built-in glyph and covers all glyphs, the fallback glyph and every byte-valued input character.

### Replay and flight state (oa-replay)

Milestone M1, "record and replay; bit-exact replay harness". Recorded feeds go in, one
deterministic flight state comes out.

- **OA-RPL-001** The flight table is a struct-of-arrays of fixed capacity (default 32,768
  flights) allocated once at construction; bad settings (capacity 0 or above 2^24, a non-positive
  age limit or sweep spacing) are errors. Its key indexes are sized to at least twice the capacity,
  so the load never exceeds 1/2.
- **OA-RPL-002** An SFDPS row, applied with the replay time as an argument, fills the flight's
  identity (callsign, computer id, departure, arrival, aircraft type, flight-plan id), last
  position (latitude, longitude, altitude, ground speed, track velocity), position time,
  last-update time, last source and controlling unit, and counts the update.
- **OA-RPL-003** A position older than the flight's last position time never overwrites it: the
  row's position fields are dropped and the row is counted as out of order (per flight and in
  total), while its other fields still apply, with the exceptions of OA-RPL-201. An equal or newer
  position applies. A row without a usable position (absent or malformed) is never out of order,
  and leaves the position time as it was (OA-RPL-200).
- **OA-RPL-004** Identity fields fill when empty and confirm when equal; a different non-empty
  callsign, departure, arrival or aircraft type is a counted field conflict and the held value
  is kept. A TBFM or TFMS row carrying metering or time content for a flight whose identity it
  contradicts applies nothing (OA-TBFM-027). The computer id is not identity (each centre assigns its own) and takes the latest.
- **OA-RPL-005** A TBFM row links to the flight whose flight-plan identifier equals the row's
  `gufi` attribute (the TBFM `gufi` is the SFDPS `flightPlan@identifier`, not the SFDPS GUFI). A
  `gufi` matching no flight creates a TBFM-first flight, which takes its real GUFI when SFDPS
  reports the same flight plan; linked, created and promoted rows are counted.
- **OA-RPL-006** A TBFM row with no `gufi` links through the `(centre, tmaId)` pair, held in a
  second fixed-size index; a row that matches nothing is counted as unlinked and applies
  nothing. The same `tmaId` from another centre is another key.
- **OA-RPL-007** TBFM rows set the metering state of each meter fix (OA-TBFM-026) from their named source points:
  ETA at the meter fix, an STA only when an STA at that same meter fix is present, runway and the
  frozen flag (`sfz`). An STA at the scheduling fix is not substituted for a missing meter-fix
  STA. A TBFM row older than the flight's last TBFM message time is refused whole and counted as
  out of order.
- **OA-RPL-008** A TBFM `DEL` change type, on the `air` or on the `mrp` section, clears the metering
  state: on the `mrp` section only that fix's, on the `air` every fix's. It does not delete the flight,
  and metering can start again. A `DEL` for a flight not held creates nothing and is counted as
  `delete_unknown`.
- **OA-RPL-009** A flight is evicted only when its last update is more than its age limit
  (default 30 minutes, configurable, for a flight with no status seen; see OA-RPL-067 for the others)
  older than the replay time, at a sweep that runs on a fixed
  cadence of replay time (multiples of the sweep spacing, default one minute). Exactly the limit
  is not older than it. Nothing is evicted between sweeps.
- **OA-RPL-010** A sweep visits slots in slot order and returns the evicted slots to a free stack,
  so slot reuse is deterministic; eviction removes the flight from every index.
- **OA-RPL-011** A full table refuses a new flight (from either feed) and counts it; it never
  evicts early to make room. Existing flights keep updating, and the refused flight is admitted
  once a sweep has freed a slot (INTERFACES IF-R1).
- **OA-RPL-012** The state hash is SHA-256 over a canonical serialisation iterating live flights
  in GUFI order, so it does not depend on insertion history: shuffled application of commuting
  updates gives the same hash.
- **OA-RPL-013** The state hash does not depend on slot assignment or eviction history, and
  changes when any column changes; an empty table's hash does not depend on capacity.
- **OA-RPL-014** The open-addressing index (linear probing, backward-shift deletion) agrees with
  a model under random inserts and removes, including with a degenerate hash that forces long
  probe runs; it refuses past load 1/2; its hash functions are fixed, unkeyed, deterministic
  functions of the key (not adversarial-robust, and bounded by the index length per operation).
- **OA-RPL-015** The flight table allocates nothing after construction: every column and index
  keeps its address and capacity through applying, refusing, sweeping and evicting.
- **OA-RPL-016** The pipeline takes replay time from each frame's `recv_unix_ns` and records a
  checkpoint (replay time, frames, rows applied, flights live, state hash) at the first frame at
  or after each multiple of the checkpoint spacing (default 10 s).
- **OA-RPL-017** Every parse, decode and apply failure is counted under its own kind (XML,
  unsupported root, bad GUFI, bad timestamp, malformed field, TBFM field, and the rest); REJECT
  and STATUS frames are counted and not decoded. Nothing is silently skipped.
- **OA-RPL-018** A frame earlier than one already seen, by no more than the clock's step tolerance
  (10 minutes), does not move replay time back and is counted as a time regression; a larger
  difference follows OA-RPL-061 to OA-RPL-063.
- **OA-RPL-019** Replaying the same recordings twice, or with the input read in any chunking
  (1 byte to 16 MiB), or with the streams named in another order, gives identical checkpoints,
  counters and final state hash.
- **OA-RPL-020** A `.oaf.gz` recording replays identically to its raw `.oaf` (chosen by the
  file's first bytes); a gzip file cut short is counted and its frames up to the cut replay.
- **OA-RPL-021** Recordings are read as streams and merged with a fixed-capacity min-heap, one
  head frame per stream, ordered by `(recv_unix_ns, feed kind, seq, stream index, byte offset)`: a
  total order, equal to a global sort of the same frames whenever each stream is in receive order.
  Memory is bounded by the number of streams times a fixed per-stream buffer, not by the input
  length (peak resident memory on the real recordings is reported by the binary's `timing` line).
- **OA-RPL-022** Corrupted recordings (every single-byte flip, truncations, random garbage and
  damage) and corrupted XML payloads never panic; a damaged frame leaves a count, and a cut inside
  a frame is a counted truncation.
- **OA-RPL-023** The `oa-replay` command line gives each file the feed kind of the flag that
  names it, sets the checkpoint spacing, age limit, sweep spacing and capacity, and rejects
  missing, zero, non-numeric and unknown arguments.
- **OA-RPL-024** In normal mode the `oa-replay` binary prints the checkpoints and a final summary (frames and
  rows per feed, TBFM linking, table totals, errors by kind, flights live and the final state
  hash); checkpoints are printed as they are recorded; a progress line (replay time, frames per
  second, replay-time to wall-time ratio, resident memory) goes to stderr every N minutes of
  replay time (default 10); every stdout line except the `timing` line is identical from run to
  run, whatever the flag order or read size; exit status is 2 for usage errors and 1 for an unreadable file.
- **OA-RPL-277** Opt-in offline replay verification takes a positive admitted-frame count, an
  ordered-input digest and a replay-state digest from an independent witness. The prefix flag
  checks its exact admitted-frame boundary. The terminal flag checks the final count and both
  digests, including when a recording ends cleanly at the wrong boundary. Either flag suppresses
  intermediate checkpoints and withholds the final summary on a mismatch or a partial replay.
  A bridge `REJECT` marker is counted and makes the replay partial.
  A partial replay that reaches the final verification check reports aggregate blocker counts
  on standard error.
  The optional settings precondition verifies a separate versioned digest of the effective
  replay settings and ordered logical feed streams before any recording path is used.
- **OA-RPL-025** Replaying the real SCDS recordings under `OPENATCA_REC` (SFDPS and TBFM) twice and
  with another read size gives identical checkpoints and the same final state hash, with no frame,
  gzip or clock error and TBFM rows linked to SFDPS flights. The final hash equals that of the
  earlier all-in-memory replay. Verified by a data run, not in CI.
- **OA-RPL-026** The canonical serialisation of a fixed table state has a pinned golden hash, so
  a change of the serialisation or of what the state holds is a deliberate, visible edit.

### FNS NOTAM messages (oa-notam)

Built on the survey in `docs/FNS_SURVEY.md` (112 real messages, AIXM 5.1 `AIXMBasicMessage` with
the FAA event extension).

- **OA-NOTAM-001** Decodes an AIXM 5.1 basic message with one `event:Event` into one row, in a
  caller-owned struct-of-arrays: event identifier (UUID), NOTAM series, number, year, type (new,
  replace, cancel), the referenced NOTAM (series, number, year, all three
  or none), location designator, affected FIR, ICAO location, cross-reference id, issue time and
  cancellation time; verified on hand-written messages.
- **OA-NOTAM-002** Times are strict: ISO-8601 UTC (`Z` only, real calendar dates, no leap second,
  1970 to 9999, a fraction of at most three digits) and the compact `YYYYMMDDhhmm` form read to
  exact Unix milliseconds; every other form is refused.
- **OA-NOTAM-003** The output has a stated capacity for rows, text bytes, polygons and vertices,
  reserved once; rows round-trip through the columns, a push at capacity writes nothing and says
  so, and the staged row keeps its budgeted size (RULESET A3, A7, C2).
- **OA-NOTAM-004** The features of a message (airport, runway, runway direction, runway element,
  taxiway, taxiway element, navaid, unit, obstacle area, vertical structure, radar system,
  primary surveillance radar) are recorded as a kind mask and the most specific kind, with the
  airport designator and ICAO indicator, the runway (or runway direction) designator, the navaid
  type and the unit designator; member order does not matter.
- **OA-NOTAM-005** The classification codes are read: Q code (`selectionCode`), scenario,
  classification (INTL, DOM, MIL) and the traffic, purpose and scope letters as bit sets; short
  codes are trimmed of surrounding white space; a letter outside the vocabulary or repeated is a
  field error.
- **OA-NOTAM-006** The start and end of the effective period come from both the `validTime` and
  the compact `effectiveStart` and `effectiveEnd`; either alone stands, and two that disagree
  are a field error on that field. An end written `PERM` or ending in `EST` sets an explicit
  permanent or estimated flag.
- **OA-NOTAM-007** The NOTAM text and the schedule are kept in a bounded string table,
  entity-decoded with white space kept exactly; a text longer than the limit, empty, or in
  several text nodes is a field error and takes no table space.
- **OA-NOTAM-008** The altitude floor and ceiling are in feet with a reference (MSL, AGL, flight
  level): `lowerLimit` and `upperLimit` (`SFC`, `GND`, `UNL` as a ceiling only, `FLnnn`, feet and
  metres above ground or mean sea level, metres rounded down for a floor and up for a ceiling) and the
  `minimumFL` and `maximumFL` pair are merged by OA-NOTAM-028; an unknown form, a value outside
  -2,000 to 100,000 ft, or a floor above the ceiling in the same reference is a field error.
- **OA-NOTAM-009** The circle is the centre of `coordinates` (`DDMM[NS]DDDMM[EW]`, whole minutes,
  range checked) in 1e-7 degree and the `radius` (1 to 999 nautical miles) in metres; a centre
  or radius alone is kept but is not a circle.
- **OA-NOTAM-010** Polygons (`posList` of runway and taxiway element surfaces) are spans of a
  shared vertex array of 1e-7 degree coordinates, closing vertex not repeated, each with its
  feature kind; a coordinate out of range or not a number, an open ring, fewer than four points,
  an odd number of values, a reference system other than EPSG:4326 as a URN, or a ring over the
  vertex limit is a field error on the row, none of the message's polygons is kept, and nothing is
  dropped silently.
- **OA-NOTAM-011** Every field has its own refusal: a malformed value is a counted field error,
  the row is kept, the field is absent and its bit is set in the row's error word; a
  single-valued field given twice, or an empty value element, is an error rather than first-wins.
- **OA-NOTAM-012** A document with no event, several events, no or an invalid event identifier, no
  or several NOTAM elements, a wrong root or namespace, or that is not well-formed XML is refused
  whole, appends nothing, is counted by reason and does not affect its neighbours.
- **OA-NOTAM-013** Reaching a row, text, polygon or vertex capacity is a refusal naming the
  table, with the rows, string table, polygons and vertices exactly as before (IF-R1); a
  document over the element limit is refused likewise.
- **OA-NOTAM-014** Elements and attributes outside the structure seen in real data, including a
  known name in another namespace and feature kinds not in the survey, are counted per path in a
  bounded table (overflow counted too) and never errors; only the topmost unknown element of a
  subtree is counted and nothing inside it is read. Known elements the decoder does not read are
  counted as `known_ignored` (OA-NOTAM-030).
- **OA-NOTAM-015** The decoder never panics: every truncation, deletion, duplication and
  replacement of each byte of messages with every feature kind and field, and seeded random
  damage, give a row or an error, with every present column inside its model range and the
  tables unchanged after a refusal.
- **OA-NOTAM-016** After construction decoding does not grow any column or table, across accepted
  and refused documents; no state leaks from one document to the next or between decoders.
- **OA-NOTAM-017** Every real FNS message of the local sample (`OPENATCA_SCDS`, directories named
  `fns*`) decodes with no rejection, no field error and no unknown path; the test reports messages,
  rows, rejections by reason, field errors by field, feature kinds, rows with geometry and
  throughput, which must be at least 20,000 messages per second (parse and decode, one thread,
  release builds). Verified by a data run, not in CI.
- **OA-NOTAM-018** Against an airspace snapshot of one ARTCC (`OPENATCA_SNAPSHOT`) the real rows'
  locations, airports, runways and navaids are resolved to model entries, and the polygons are
  tested against the model's ARTCC boundary; the distinct identifiers and rows that resolve are
  reported for all rows and for the model's own FIR. Verified by a data run, not in CI.
- **OA-NOTAM-019** Field names, bits and display tables agree.
- **OA-NOTAM-020** The cross-check resolves a location to a model airport (identifier or
  alternate), fix, navaid, terminal waypoint or ARTCC; an airport to a model airport; a runway
  when the airport resolves and every end named is a threshold of that airport; and an ILS when
  the airport has a localizer; it counts distinct identifiers and rows per role and scope and
  lists those that do not resolve.
- **OA-NOTAM-021** The cross-check reports which polygons touch the model's own ARTCC boundary
  (high and low) by geodesic containment of vertices and boundary samples, and how many circle
  centres are inside it; polygons oa-geo refuses and boundaries oa-geo refuses are counted, not
  errors.
- **OA-NOTAM-022** A ring coordinate too large for the scaler (twelve integer digits at 1e-7, or a sum past
  `i64`) is refused, not wrapped: the polygons field is a counted error with nothing kept, and a following
  message still decodes.
- **OA-NOTAM-023** A namespace URI written with a character reference compares as its expanded text, so its elements
  are not counted as another namespace.
- **OA-NOTAM-024** A referred number and year without a referred series is a valid reference (the local format
  names the cancelled or replaced NOTAM that way) and leaves the referred series zero; a referred series alone, or
  a year alone, is still a malformed reference.
- **OA-NOTAM-025** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-NOTAM-026** The FAA FNS AIXM 5.1 event encoder round-trips what the decoder retains.
  - **Round trip:**
    - event fields;
    - ordered feature time slices;
    - supported designators and airport indicators;
    - polygon geometry.
    XML text is escaped.
  - **Permanent end.** A `PERM` end with a concrete event-valid end round-trips. With no concrete end,
    the encoder emits `indeterminatePosition="unknown"`. The other GML indeterminate states (`after`,
    `before`, `now`) are refused, not collapsed into `unknown`.
  - **Refused rows.** Rows retaining `canceled`, `xovernotamID` or `icaoLocation` are refused,
    because the FAA FNSE 5.1 EventExtension schema does not declare them. The decoded row stays
    available.
  - **Capacity.** Sixteen features per row is a default memory budget, not an AIXM limit. A caller
    can supply more.
  - **Atomic refusal.** A refusal, or a destination that is too small, leaves the output bytes
    unchanged.
  - **Schema check.** A test checks emitted fixtures against structural facts of the SHA-pinned AIXM
    5.1, Event and FNSE schemas: element order, NOTAM type and classification facets, the GML
    time-position values, and polygon-ring constraints.
  - **Limits.** Not a full XSD validator, a general AIXM encoder or a SWIM publisher.
- **OA-NOTAM-027** An estimated (`EST`) end is not a hard end: the NOTAM leaves on its cancelled time,
  or after thirty days without an update, counted as `expired_estimated`. A permanent NOTAM never ages
  out. One with an unknown end leaves after thirty days without an update, counted as
  `expired_unknown_end`. Both counts are printed beside `expired`.
- **OA-NOTAM-028** When `lowerLimit`/`upperLimit` and the `minimumFL`/`maximumFL` pair differ in the
  same reference, the wider is kept (the lower floor, the higher ceiling); in different references the
  bound is a field error. Either way the row carries `FLAG_LIMIT_CONFLICT` and is counted once in
  `limit_conflicts`. `UNL` as a floor is a field error.
- **OA-NOTAM-029** An unknown `issued` time never orders. An update with one is applied and counted in
  `issued_unknown`. A cancellation with one is applied, and its tombstone refuses every redelivery
  except one with a known issue time after the tombstone's receive time.
- **OA-NOTAM-030** Known elements carrying a value the decoder does not read are counted as
  `known_ignored`; the replay report prints it with the unknown element and attribute counts.

- **OA-RPL-027** A frame whose receive time goes backwards inside one stream is not reordered
  (that would need unbounded lookahead): it is emitted in file order and the pipeline counts a time
  regression.
- **OA-RPL-028** Rotated recordings of one feed chain in name order (`--sfdps-dir`, `--tbfm-dir`,
  `--tfms-dir`, `--fns-dir`, or several files in one stream, raw or gzip, any mix) and replay
  identically to the unsplit recording, with the same checkpoints and final state hash.
- **OA-RPL-029** TFMS and FNS payloads are decoded (OA-RPL-041 to OA-RPL-059); a payload of the wrong
  kind of document is counted under its typed error, and nothing is left in a "not applied" bucket
  (the `not_applied` count stays in the summary line and is always 0).

### ADS-B in the replay (oa-replay)

ADS-B reports (`docs/ADSB_PAYLOAD.md`) merge with the SWIM recordings in one time-ordered stream
(the input path of the M2 benchmark).

- **OA-RPL-030** The ADS-B aircraft table keeps, per address (the 24-bit address, with the
  non-ICAO bit making a separate key), the latest report (time, latitude, longitude, barometric
  altitude, ground speed, track, flags, source type) and counts; callsign, squawk, category and the
  quality fields (NIC, NACp, NACv, SIL, SIL type, version, GVA, SDA) are carried forward from
  reports that have them.
- **OA-RPL-031** The ADS-B table is a struct-of-arrays of fixed capacity (65,536 aircraft) allocated
  once; a new address when it is full is refused and counted (per table and per feed), known
  aircraft keep updating, and no column moves or grows. Aircraft not heard for a while are freed
  (OA-RPL-065).
- **OA-RPL-032** An ADS-B report older than the aircraft's held report is refused whole and counted
  (per aircraft, in total and per feed); an equal time applies.
- **OA-RPL-033** The ADS-B table is part of the replay state hash (`replay_hash`, used by every
  checkpoint and the final hash) in address order, so the hash does not depend on the order
  aircraft were first seen, and changes with any column or count.
- **OA-RPL-034** Until an ADS-B frame has been fed the replay hash equals the flight-table hash, so
  the checkpoints and final hash of every replay without ADS-B are unchanged (pinned to the value the
  code gave before ADS-B existed).
- **OA-RPL-035** An ADS-B payload whose header or length `oa_adsb::decode_payload_lenient` refuses
  (length, magic, layout, too many records) is counted under its own error kind and applies none of
  its reports; no corruption of a payload panics.
- **OA-RPL-036** ADS-B is a feed kind of its own that sorts after TFMS and FNS in the merge key, so
  at an equal receive time SWIM frames come first and ADS-B last, whatever order the streams were
  named in; the merged order is still the global sort of the total key (OA-RPL-021).
- **OA-RPL-037** A mixed SFDPS, TBFM and ADS-B replay of hand-made recordings gives the same
  checkpoints, counters and final hash in every stream order and read size, with the right frame,
  row, aircraft and error counts.
- **OA-RPL-038** `--adsb <file>` and `--adsb-dir <dir>` give a file or a directory of rotated
  recordings the ADS-B feed kind; the binary prints the ADS-B feed line, an `adsb` table line and
  the errors, identical run to run and across read sizes and rotation.
- **OA-RPL-039** Replaying a real ADS-B clip written by `oa-adsb-clip` (`OPENATCA_ADSB_CLIP`) twice
  and with another read size gives identical checkpoints and final hash, with no error and no
  refused aircraft. Verified by a data run, not in CI.
- **OA-RPL-040** An `oa-replay` merge of a one-second-frame ADS-B clip and a SWIM feed gives the
  frames in receive-time order, interleaved at about one-second granularity.

### TFMS and FNS in the replay (oa-replay)

TFMS flight and flow messages (`oa-tfms`) and FNS NOTAMs (`oa-notam`) are applied to tables of their
own beside the flight table. Both are bounded, struct-of-arrays, and left out of the state hash until a
frame of their feed has been fed (as the ADS-B table is).

- **OA-RPL-041** The TFMS flight table keeps, per flight reference, the latest value of each estimate and
  time the messages carried (estimated and actual departure and arrival, original, runway, gate, fix and
  coordination times, estimate flags and types, status), leaving a value alone when a later row lacks it; a replaced time takes its type and
  estimate flag from the replacing row, or none (OA-TFMS-032);
  identity (acid, departure, arrival, identifier) fills an empty column and a disagreement is counted.
- **OA-RPL-042** A TFMS flight row older (by `sourceTimeStamp`) than the flight's latest is refused whole
  and counted; an equal time applies.
- **OA-RPL-043** A TFMS flight links to the SFDPS flight whose flight-plan identifier equals its
  identifier, or, with no identifier, to the single SFDPS flight with its acid, departure and arrival;
  an ambiguous key and an identifier that matches nothing leave it unlinked; the link is the SFDPS GUFI,
  retried while unlinked (the identifier every row, the acid key on the 1st, 2nd, 4th, 8th ... row) and counted by method.
  A text link is re-checked under OA-TFMS-031.
- **OA-RPL-044** TFMS programme rows (restrictions, advisories, FCA/FEA, airport configurations) keep one
  row per programme key with the latest row, count rows by program type, refuse an older row, and leave
  the table at the first sweep after the programme's end time.
- **OA-RPL-045** A TMI flight list entry sets the flight's TMI update type, flight-list entry count, first
  FCA identifier, TMI update time and status.
- **OA-RPL-046** The TFMS flight table has a fixed capacity: a new flight with no free slot is refused and
  counted, a held flight still updates, a flight silent for six hours of replay time is evicted at a
  sweep and its slot is reused.
- **OA-RPL-047** A TFMS payload that is not well-formed XML, not a TFMS document, has a refused field or
  is counted under its own typed error and applies nothing; the next good payload applies. A
  document refused whole for a full text table counts every message it holds. A payload
  with more rows than the row tables hold applies the rows that fit (OA-RPL-073).
- **OA-RPL-048** A TFMS flight row with no flight reference is not applied and is counted.
- **OA-RPL-049** FNS new, replacement and cancellation NOTAMs are keyed by series, number and year (a
  local-format NOTAM, which has no series, by its location in the series' place): a
  replacement removes the NOTAM it names and is stored, a cancellation removes the NOTAM it names and is
  not stored, and a replacement or cancellation naming nothing held is counted.
- **OA-RPL-050** A NOTAM re-issued under a held identity replaces it whole, unless it was issued earlier
  than the held one, which is refused whole and counted. An unknown issue time never orders
  (OA-NOTAM-029).
- **OA-RPL-051** A NOTAM leaves the table at the first sweep after its end or cancelled time in replay
  time, under the end rules of OA-NOTAM-027; a reader can ask how many are in force at a time.
- **OA-RPL-052** A NOTAM keeps its circle, altitude limits and references, affected feature, polygon and
  vertex counts and the bounding box of its polygon vertices: the latitude range and the smallest
  longitude interval covering them, with the west end larger than the east end when the interval
  runs through 180 degrees.
- **OA-RPL-053** An FNS payload that is not well-formed XML or is refused by the decoder, and a row with
  no usable identity, are counted under typed errors and applied to nothing; a malformed
  field is counted and treated as absent.
- **OA-RPL-054** The NOTAM table has a fixed capacity and refuses and counts a new NOTAM when full.
- **OA-RPL-055** Until a TFMS or an FNS frame has been fed the replay hash is the one it was before they
  were applied, so SFDPS and TBFM replays (with or without ADS-B) hash unchanged.
- **OA-RPL-056** Once fed, the TFMS flight, TFMS programme and FNS tables are in the replay hash, each
  table's change moves it, and the same frames give the same hash.
- **OA-RPL-057** A mixed SFDPS, TFMS, FNS replay from hand-made recordings gives the same checkpoints,
  errors and final hash whatever the order the files are named in and however they are chunked.
- **OA-RPL-058** TFMS and FNS STATUS and REJECT frames are counted as other frames and apply nothing.
- **OA-RPL-059** Replaying the real 2026-11-14 SCDS TFMS and FNS samples (`OPENATCA_DATA`, `.msg`
  files given synthetic one-second receive times by the test) twice gives identical checkpoints,
  errors and final hash. Verified by a data run, not in CI.
- **OA-RPL-060** The TFMS, programme and NOTAM tables allocate nothing after construction: every buffer
  keeps its address and capacity through applying, sweeping and reusing slots.

### Clock, ages and oversized documents (oa-replay)

- **OA-RPL-061** One frame whose receive time is more than 2 minutes ahead of the replay clock and of its
  feed's last frame does not move the clock, is processed at the old time and is counted as held, and nothing is evicted
  because of it.
- **OA-RPL-062** A forward step of the receive times confirmed by three consecutive frames (each no
  earlier than the one before, all more than 2 minutes ahead) moves the clock to the third frame and
  shifts the last-update times in the flight, TFMS, programme and NOTAM tables by the same amount, so
  no flight is evicted by the step and eviction goes on from the new time.
- **OA-RPL-063** The same for a step back: three consecutive frames more than 2 minutes behind the
  clock move it back (the earlier ones are counted as time regressions as before), the tables' times
  shift with it, and time is not frozen.
- **OA-RPL-064** A replay whose frames are never more than 2 minutes from the clock (small
  regressions included) hashes exactly as it did before the step rules, so the existing hashes hold.
- **OA-RPL-065** The ADS-B table frees an aircraft whose held report is more than 30 minutes older than
  the replay clock, at a sweep each minute of replay time, and reuses the slot; a long run or a flood
  of addresses therefore fills the table only while it lasts, and the hash does not depend on slot
  assignment.
- **OA-RPL-066** An ADS-B report whose time is more than 2 minutes after the replay clock is refused
  and counted before it takes a slot or becomes the held report, so it cannot make the real reports of
  that aircraft look out of order.
- **OA-RPL-067** A flight stays as long as its latest SFDPS flight status allows without a message:
  active 2 hours, proposed 4 hours, completed, cancelled or dropped 10 minutes, no status seen 30
  minutes (each configurable), judged at the sweep.
- **OA-RPL-068** An SFDPS document with more messages than the event table has rows applies the first
  messages that fit; the others are counted, one each, as row-capacity errors.
- **OA-RPL-069** An SFDPS document whose route text does not fit the string table applies the messages
  before the first that does not fit; the others are counted, one each, as string-capacity errors.
- **OA-RPL-070** A TBFM document with more rows than the row table applies the rows that fit; the
  others are counted, one each, as capacity errors.
- **OA-RPL-071** Wild frames that are scattered, or that disagree in direction or order, never confirm
  a step and each is counted as held; confirmed forward and backward steps are counted separately.
- **OA-RPL-072** ADS-B evictions and refusals for time are counted, appear in the replay hash from the
  first of either (under a new tag; a replay with neither hashes as before), and the same history
  gives the same hash.
- **OA-RPL-073** A TFMS document with more flight or programme rows than the row tables applies the
  rows that fit; the others are counted, one each, as capacity errors.
- **OA-RPL-074** The three state ages are settings that must be positive and have command-line flags
  (`--active-age-secs`, `--proposed-age-secs`, `--terminal-age-secs`).
- **OA-RPL-075** A flight's age limit follows its latest status: a message with no status leaves it, a
  new status replaces it.
- **OA-RPL-076** Ten-digit TFMS flight references and restriction identifiers that differ by a multiple of 2^32
  are different flights and programmes; the state hash writes an identifier below `u32::MAX` as four
  bytes as before and a larger one as an escape plus eight bytes.
- **OA-RPL-077** An ADS-B record whose position or flags are out of range is dropped and counted under
  the bad-record error kind, one for each; the other records of its payload are applied, and a record
  with only an unknown source, a bad measurement or a set reserved byte is kept.
- **OA-RPL-078** A frame more than 2 minutes ahead of the clock and of its own feed's last frame is
  held, not accepted: 9.9 minutes ahead, repeated among honest frames, never moves the clock and the
  honest frames are never counted as regressions.
- **OA-RPL-079** Each feed's frames are compared with that feed's own last frame: feeds whose receive
  times differ by a constant under the tolerance count no regressions against each other, a frame
  before its own feed's last is still a regression, and a feed steadily more than the tolerance behind
  the others is held and never steps the clock.
- **OA-RPL-080** A confirmed step marks every flight, programme and NOTAM row as stale until it is
  updated; the marked rows are counted (`stale_marked`) and the rows still stale can be counted at any
  time (`pipeline_stale_count`); eviction ages are as before.
- **OA-RPL-081** A frame time equal to `i64::MIN`, the clock's "no frame yet" value, is held and counted,
  never taken as the clock or as a candidate: five such frames neither step the clock nor let a later
  frame a day ahead be taken as a first frame, and before the first frame it is held as well.
- **OA-RPL-100** (proof) `clock_observe` never panics or overflows for any clock state, feed index (any
  `usize`) and frame time (any `i64`, including the extremes) from any reachable candidate state (every
  candidate count at most `CLOCK_CONFIRM_FRAMES`); a step is returned only on the frame that completes a run of
  `CLOCK_CONFIRM_FRAMES` consecutive candidates of that frame's feed, with the saturated difference as its
  delta, every candidate count is then cleared, no step is returned from an empty candidate state, and a frame
  never adds candidates to another feed.
- **OA-RPL-101** (proof) From any state the pipeline can hold (every feed with an accepted frame has it at or
  before the clock), one frame that is accepted moves a running clock forward by at most `CLOCK_TOLERANCE_NS`
  (2 minutes), or by at most `FEED_GAP_MAX_NS` (30 minutes) when no other feed has ever had an accepted frame,
  and the state stays consistent with the clock that results.
- **OA-RPL-150** A feed's candidate frames behind the clock continue one run only when each is within the
  tolerance of the one before, in either direction: a genuine step back whose three frames arrive up to a
  second out of order confirms on the third; candidates ahead of the clock continue a run when each is not
  more than the tolerance before the one before and not more than 30 minutes after it. Candidates a day apart
  each start a new run and never confirm.
- **OA-RPL-170** A confirmed step shifts every ADS-B report time by the step (when the report times follow the recorder, see
  OA-RPL-250) as it does the other tables' ages, and marks each aircraft stale (counted in `stale_marked`, counted by `adsb_stale_count`): a forward
  step of an hour keeps every aircraft that was live, and a backward step of ten minutes accepts the next
  genuine reports.
- **OA-RPL-250** A confirmed step is held by the ADS-B table as pending, without moving any report time, until
  the next report settles whether the report times follow the recorder's clock or keep their own: the report's
  lag behind the clock is read both ways, and a reading fits when the report is at most 2 minutes ahead and at
  most 30 minutes behind. If only the first fits, or both and its lag is no larger in size, the held times shift
  by the step; otherwise if the second fits the table's `offset_ns` takes the step and the held times stay. A
  report stamped by a clock that did not step, after a forward or backward step, is applied, not refused out of
  order or too far ahead. Each resolution is counted (`domain_follows_clock`, `domain_kept_own`). The
  offset and the pending step are hashed only when either is non-zero.
- **OA-RPL-251** Ages are measured against the clock minus the offset and the pending step, so a sweep while a
  step is pending evicts nobody the step did not age, however long no ADS-B frame comes.
- **OA-RPL-252** A report that fits neither reading while a step is pending is refused as too far ahead and
  counted, and the step stays pending until a report that fits.
- **OA-RPL-253** Steps before the first report add; the resolution uses their sum.
- **OA-RPL-254** The progress line's replayed span is computed with saturating arithmetic: a stream whose
  clock steps are each representable but whose total span is not does not stop the run.
- **OA-RPL-255** A file is read in pieces of at most `MAX_CHUNK` bytes; its size never sets an allocation.
- **OA-RPL-276** Offline stream advance renews its finite reader allowance only between bounded steps; over input of
  six scan quotas of garbage followed by a valid frame it emits that frame, conserves source bytes, takes at least
  five steps, and no step's measured scan, CRC, copy or compaction work exceeds one quota.
- **OA-RPL-171** A stale mark is cleared only by an accepted update that carries what the row shows: an ADS-B
  report that is accepted, an SFDPS row whose position was not refused as older and that carries a position or
  a flight status. A refused older position, or an SFDPS amendment with neither, leaves the row stale.
- **OA-RPL-172** A TBFM row clears the stale mark only when it carries metering state (a delete, a meter fix,
  a runway, a time or a freeze flag); a row of identity alone does not.
- **OA-RPL-173** The stale marks are part of the state hash, in every table, written only when some row is
  stale so a replay with none hashes as it did.
- **OA-RPL-174** A confirmed step whose size does not fit in 64 bits is not applied: the clock and every age
  are kept, the candidate state is kept as it was, and the step is counted under `clock-step-overflow`.
- **OA-RPL-200** The position time is written only together with a position: a row whose position is absent or
  malformed leaves the flight's position time as it was, whatever `positionTime` it carries, so a later valid
  position older than that row's time (but not older than the held one) is applied.
- **OA-RPL-201** Each flight keeps the timestamp of the newest SFDPS message applied to it. A message older than
  that does not change the flight's status, controlling unit or computer id and is counted as a stale amendment
  (`stale_amendments`). A message with no usable timestamp is
  applied as before and counted (`no_source_time`). The source times and the counters are part of the state
  hash, written only when some flight has a source time or a counter is not zero.
- **OA-RPL-202** A claim on a flight-plan identifier held by another flight succeeds only if that flight's
  newest SFDPS message is older than the claiming message; otherwise the old message does not take the
  identifier, and is counted (`plan_refused_old`). A TBFM update for the identifier links to the owner. A claim
  with no source time (TBFM, or an SFDPS message with no timestamp) takes the identifier as before.
- **OA-RPL-203** A cancelled or replaced NOTAM leaves a tombstone (identity, and the `issued` time of the
  cancelling or replacing notice). A new or replacing notice whose identity has a tombstone and whose `issued`
  time is not later than the tombstone's is refused and counted (`tomb_refused`, an out-of-order row), so a
  redelivery cannot bring it back (a tombstone with an unknown issue time follows OA-NOTAM-029); a cancellation or replacement of a NOTAM not held still leaves a tombstone,
  so a cancellation that arrives first holds.
- **OA-RPL-204** A tombstone is kept until the cancelled NOTAM's end (or cancelled) time if it was held and had
  one, else for seven days of replay time from the cancellation (a redelivery arrives within hours; a week is far
  past any seen), then dropped at the next sweep (`tomb_expired`). A confirmed step of the replay clock moves a
  tombstone held for replay time with the clock (OA-RPL-263).
- **OA-RPL-263** A tombstone's deadline records its basis: the notice's own end or cancelled time (feed time) is
  never moved by a clock step; the seven-day span of replay time is moved by it, forward or back, so a step
  never shortens a tombstone's protection (a redelivered old NEW is still refused after a forward correction
  past the seven days).
- **OA-RPL-264** When a merge or an after-frame hook ends the run with an error, the frame and gzip error
  counts found so far are already in the pipeline's own counts, and the error is still returned.
- **OA-RPL-265** `replay_state_digest` covers the basis of each live NOTAM tombstone's time (a span of replay
  time, or the notice's own end), which decides whether a step of the replay clock moves it: two states
  that differ only in that flag have different digests. Nothing is added while no tombstone is held, and
  `replay_hash` is unchanged.
- **OA-RPL-266** A recording with a monotonic time per frame and a genuine gap (the wall time elapsed is the
  monotonic time elapsed, up to a difference within the clock tolerance of 2 minutes, the frame ahead of the
  clock) is accepted at once at its own time (`Tick::RealGap`): no age is shifted, no row is marked stale,
  and a flight silent for the gap expires under its age limit (an ACTIVE flight after 3 hours), also when
  the first frame after the gap waited seconds in the recorder before it was stamped (OA-RPL-272).
- **OA-RPL-267** A frame whose wall time is far from the clock while the monotonic time elapsed is short
  (a step of +3 hours in 1 second, or a step back) is a step of the recorder's clock: handled by rules
  4 to 6 as before, and counted in `Clock::mono_steps`.
- **OA-RPL-268** A recording with no monotonic time (`OAF1` frames, or `process_frame`) replays exactly as
  before the field existed: the same clock, tables, counters and `replay_state_digest`.
- **OA-RPL-269** `replay_state_digest` covers every time-domain decision (counts, a running hash of each
  decision's kind and elapsed times, and each feed's reference), written only once there is a monotonic
  reference or a decision, so two replays that classify a gap differently differ.
- **OA-RPL-270** The classification at its tolerance: elapsed times differing by exactly
  `CLOCK_TOLERANCE_NS` (2 minutes) are time that passed, one nanosecond more is a step; a monotonic time
  that went back, a frame with none, and a frame behind the clock are not classified as a real gap.
- **OA-RPL-271** Monotonic times are compared only between frames of the same stream: two recordings of the
  same feed from different recorder runs, whose monotonic origins happen to make a gap look genuine, are
  not classified, and `process_frame_mono` and `clock_observe_mono` take the stream. A feed's monotonic
  reference is dropped when a step confirmed by another feed forgets or re-bases its record.
- **OA-RPL-272** The wall time elapsed since a feed's last frame is split exactly into the monotonic time
  elapsed (time that passed) and a step (the rest). A step within the clock tolerance is noise; a larger one
  goes through the candidate run, the vote and the confirmation of rules 4 to 6, and when it confirms the
  ages shift by the step alone (never more than the clock's move), so a gap that is partly a step ages
  every row by the time that passed and translates only the step.
  `MONO_AGREE_TOL_NS` (10 seconds) agree, one nanosecond more is a step; a monotonic time that went back, a
  frame with none, and a frame behind the clock are not classified as a real gap.
- **OA-RPL-273** A cancellation removes the held NOTAM it names only when that version was issued at or before
  the cancellation; a version issued after it is kept and the cancellation is counted (`cancel_stale`, hashed
  only when not zero). Either way the cancellation leaves its tombstone, so the NOTAM held and the tombstone
  issued time are the same in every arrival order of a notice, its cancellation and its reissue.
- **OA-RPL-274** The longitude cover of a wide polygon set (more than half a turn) takes the largest gap between
  neighbouring vertex longitudes from one sort, not a scan of every vertex against every other: the work grows as
  n log n, and the cover equals the pairwise method's.
- **OA-RPL-205** The tombstone table is of fixed size (set when the NOTAM table is made, by default the size of
  the NOTAM table); when it is full the oldest tombstone is evicted and counted (`tomb_evicted`). Tombstones are
  part of the state hash, after the NOTAMs, only when there are some or a tombstone counter is not zero.
- **OA-RPL-206** Programmes whose title or element differ after byte 24 are different programmes: a longer
  identity is kept whole in a fixed pool of cells made at init and compared whole on lookup. A new programme whose
  title or element is over 512 bytes, or for which no cell is free, is refused and counted (`refused_long`,
  reported as a full table); two different identities are never merged.
- **OA-RPL-275** A NOTAM is its series (or `!` and its location when it has none), number and year. A local-format
  row that cancels or replaces names the referred NOTAM by number and year; the referred series is `!` and the
  row's own location, so the cancellation removes that office's NOTAM and not another office's of the same number.

- **OA-RPL-180** Frames reach the clock in merged receive order, so a stream whose times run ahead cannot move
  the clock ahead of another stream that still has frames: a stream walking 119 s per frame beside a stream
  talking every second for 30 minutes leaves the clock never more than the tolerance past the second stream's
  latest frame and never evicts its flight.
- **OA-RPL-181** A forward run of `CLOCK_CONFIRM_FRAMES` candidates is a step with no vote (in merged order
  the other feeds are silent over the gap); a backward run is a step only if the feeds backing the new time
  (the stepping feed and every other feed with an open candidate on that side within the tolerance of the
  frame) are at least as many as those backing the old clock (every other feed with an accepted frame, no
  candidate and a last frame within the tolerance of the clock). A refused backward run is counted in
  `steps_outvoted` and asks again on the feed's next candidate.
- **OA-RPL-182** A feed whose times jump ten minutes back while three others agree is outvoted: no backward
  step, the refusals are counted, and the clock ends with the three.
- **OA-RPL-183** A feed ten minutes behind that speaks first in merge order starts the clock; three feeds that
  agree ten minutes later take it with one forward step.
- **OA-RPL-184** A step back of an hour on every feed at once is one backward step, however the frames
  interleave, with every age shifted (nothing evicted) and the rows marked stale.
- **OA-RPL-185** In a single-feed recording a frame later than the feed's last by at most 30 minutes is
  accepted and the clock follows it, so frames 5 minutes apart move the clock each time with no step, and rows
  age out as time passes.
- **OA-RPL-186** In a single-feed recording a gap over 30 minutes is a confirmed step (the ages carry over the
  pause), as for any run of three candidates.
- **OA-RPL-187** Two interleaved feeds that are both sparse (gaps over the tolerance) do not freeze the
  clock: the feed that speaks first runs alone while the other has no accepted frame, then the clock moves by
  forward steps (11 over 30 frames of each feed, 2.5 minutes apart, trailing the newest frame by under 15
  minutes) with no step back.
- **OA-RPL-188** (proof) A step is returned only for three candidates; a backward step also needs the vote
  (at least as many backers of the new time as of the old clock); a refused backward step is held and
  counted with the run kept at the limit; three forward candidates in a row are always a step; a forward step,
  a backward step, a counted refusal and a lone-forward advance are each reachable.
- **OA-RPL-189** The limit of the single-feed rule: in a single-feed recording one wild frame less than 30
  minutes after the feed's last is accepted (a gap and a glitch cannot be told apart), one more than 30
  minutes after it is held as a candidate.
- **OA-RPL-190** A feed that resumes alone after a pause, with another feed's last frame just before the pause
  (merged order), takes a forward step after three frames: the ages of both feeds' rows are shifted and the
  rows marked stale, not refused.
- **OA-RPL-230** The pipeline's checkpoints are held in a ring allocated at construction (`checkpoint_ring`,
  default 8,640, 24 hours at the default 10 s); when it is full the oldest undrained checkpoint is dropped
  and counted (`checkpoints_dropped` in the summary) and the ring never grows, however many checkpoints
  are recorded.
- **OA-RPL-231** Consumers take checkpoints out with `pipeline_drain_checkpoints`: a run that drains as it
  goes (the `oa-replay` binary, the benchmark loader) drops none, even with a ring of one.
- **OA-RPL-232** `checkpoint_ring` of 0 and a checkpoint spacing under 1 second are refused when the
  pipeline is built (a checkpoint hashes every table, so a shorter spacing would hash on every frame).
- **OA-RPL-233** `replay_hash` is the hash of the table contents; `replay_state_digest` adds the replay
  time, every field of the clock and the sweep and checkpoint cadence state: two pipelines with equal
  content hashes but different clocks (one holding a candidate step) have different digests, and the
  same further frames then step one and not the other. `replay_hash` is unchanged.
- **OA-RPL-234** A failed write of a checkpoint line, the summary or the timing line stops `oa-replay`,
  prints one line on stderr (a closed pipe is named) and exits with status 1; the checkpoint whose line
  failed is not counted as printed.
- **OA-RPL-235** A failing after-frame hook stops `run_streams_with` at that frame and its error is
  returned; no later frame is read.

## M5 — Terrain and obstacles

### GeoTIFF elevation (oa-tiff)

- **OA-TIFF-001** Reads classic TIFF 6.0 in little and big endian; a bad byte-order mark or magic
  number is refused, BigTIFF (magic 43) is refused with a typed error, and truncated headers are
  errors.
- **OA-TIFF-002** Reads strips (any rows per strip, including a short last strip) and tiles
  (including tiles that overhang the right and bottom edges), uncompressed, giving the samples
  that were written.
- **OA-TIFF-003** Decompresses Deflate (tags 8 and 32946) through the zlib wrapper, checking the
  header, refusing a preset dictionary and verifying the Adler-32 and the exact decompressed size.
- **OA-TIFF-004** Decodes TIFF 6.0 LZW (MSB-first, early change, clear codes, table full) to
  exactly the size the segment needs, and refuses bad codes, streams that end early and streams
  that run long.
- **OA-TIFF-005** Applies predictor 2 (horizontal differencing, 16-bit integers) and predictor 3
  (floating point byte planes), in both byte orders, with every compression and in both layouts,
  restoring float bit patterns exactly; a predictor that does not fit the sample type is refused.
- **OA-TIFF-006** Reads one sample per pixel as 32-bit float or 16-bit signed integer; other
  layouts, other sample counts, planar data and other compressions are refused with a typed error.
- **OA-TIFF-007** Places samples by the GeoTIFF raster-type convention: for `PixelIsArea` the
  tiepoint is the outer corner of the pixel and samples are half a pixel inside it, for
  `PixelIsPoint` the tiepoint is the sample; a tiepoint away from the raster origin is honoured.
- **OA-TIFF-008** Accepts only geographic rasters in NAD83 (4269) or WGS 84 (4326) with axis-aligned
  pixels, one tiepoint and a positive finite pixel scale inside the valid latitude and longitude
  range; missing or inconsistent georeferencing and `ModelTransformation` are refused.
- **OA-TIFF-009** Turns the `GDAL_NODATA` value and any non-finite sample (NaN, infinity) into
  NaN samples and counts them; an unparsable nodata text is refused. A file with no declared
  nodata is checked under OA-TIFF-096.
- **OA-TIFF-010** Enforces stated limits (file, dimension, pixel count, segment, tag value count,
  IFD entries, ASCII length) and never panics: every truncation, byte inversion and seeded random
  input gives a grid or an error; a repeated tag is refused.
- **OA-TIFF-011** `grid_elevation_at` interpolates bilinearly, is exact at samples, reproduces a
  plane exactly, reports points beyond the outermost samples as outside, and reports a cell with
  any nodata corner as no data rather than averaging the rest.
- **OA-TIFF-012** `grid_max_in_radius` returns the highest valid sample within a great-circle
  radius with its position, counts valid and nodata samples, reports whether the circle's edge lies
  inside the data, and refuses a bad centre or a radius that is not positive, finite and within the
  limit.
- **OA-TIFF-013** `grid_max_in_polygon` does the same inside a polygon (even-odd in the
  latitude/longitude plane, concave polygons included), and refuses polygons with fewer than three
  or too many vertices, non-finite vertices or a span over 180 degrees of longitude.
- **OA-TIFF-014** A tile set answers elevation, radius and polygon queries across tile edges for
  both overlapping tiles and abutting tiles whose lattices line up, agrees with the same query on
  the undivided grid, does not invent a value across tiles that do not line up, and prefers a tile
  with data over one with nodata.
- **OA-TIFF-015** Tile sets over the tile limit are refused, empty sets answer outside, and
  polygons over the vertex limit are refused.
- **OA-TIFF-016** On the real USGS 3DEP 1 arc-second tiles (`OPENATCA_DATA`) every tile is 3612 by
  3612, pixel-is-area, its nominal degree begins on an integer degree at a pixel corner, shared
  borders with the east and north neighbours coincide in position, agree in value to within a metre
  for all but a fraction of a percent of samples, and match far better than the same overlap shifted
  by one pixel. Verified by a data run, not in CI.
- **OA-TIFF-017** For every NASR airport inside the loaded tiles the 3DEP elevation at the airport
  reference point is compared with the surveyed field elevation; the test reports count, median,
  95th percentile and the ten worst per airport kind, and the same comparison with the sampling
  point moved by half and whole pixels; it requires a median under 15 ft and a 95th percentile under
  60 ft for land airports. Verified by a data run, not in CI.
- **OA-TIFF-018** For every DOF obstacle inside the loaded tiles `AMSL - AGL` is compared with the
  3DEP elevation at its position, verified and unverified separately; the test reports median, 95th
  percentile and the ten worst, and requires a median under 25 ft for verified obstacles. Verified
  by a data run, not in CI.
- **OA-TIFF-019** On two adjacent real tiles a tile set answers elevation points on both sides of
  the shared edge to within a metre of the owning tile, and a radius across the seam returns the
  highest sample of both tiles. Verified by a data run, not in CI.

- **OA-TIFF-020** The `*_conservative` radius queries count a sample when any quad it is a corner
  of touches the circle (the closed square of one full step around its centre, a superset of the
  `PixelIsArea` pixel and valid for `PixelIsPoint`), so no interpolation between samples can exceed
  the result; a high sample clipped by the circle edge is found, a query smaller than one cell
  returns the corners of the cell it lies in, and a sample two steps out is not counted.
- **OA-TIFF-021** The conservative radius is a WGS 84 geodesic distance bounded below with the
  smallest meridian and prime-vertical radii over the latitude band the radius can reach, so a
  sample within the true distance always counts and over-inclusion is bounded (documented, tested
  against Vincenty's inverse formula at 0.5, 20, 41 and 60 degrees); a circle reaching a pole or
  crossing the antimeridian is refused with a typed error.
- **OA-TIFF-022** The conservative polygon queries count a sample when its footprint touches the
  polygon (edge contact, containment either way, concave polygons, polygons smaller than a cell).
- **OA-TIFF-023** The conservative queries across a tile set (abutting and overlapping tiles)
  return what the undivided grid returns; for overlapping tiles a valid sample beats nodata.
- **OA-TIFF-024** A conservative result is never a bare number: it is complete or incomplete, and
  an incomplete one carries the count of nodata samples, the count of missing samples (the area
  leaves the loaded data, including past the outermost samples), the number of whole-degree squares
  holding them, and the highest valid sample as a lower bound only.
- **OA-TIFF-025** Conservative queries refuse an empty tile set, tiles that do not share one
  lattice, too many tiles, too large a region, a bad radius, a bad centre and bad polygons.
- **OA-TIFF-026** On random small grids the conservative radius maximum is never below a
  brute-force reference (bilinear and nearest-sample surfaces sampled at 1/16 of a step, inside the
  circle by WGS 84 distance) and never above the best sample within the documented over-inclusion
  margin.
- **OA-TIFF-027** The same property for polygons against a brute-force reference.
- **OA-TIFF-028** On a 3 by 3 block of real 3DEP tiles around Chicago (`OPENATCA_DATA`), for 500
  random points and radii of 1, 3 and 5 nm, every conservative answer is complete and not below the
  centre-only maximum except for the sphere-versus-ellipsoid radius difference (under 1% of
  queries); the test reports how often and by how much (in feet) it exceeds it and the query time.
  Verified by a data run, not in CI.
- **OA-TIFF-029** Before the elevation array is sized from the declared dimensions, every strip or
  tile must lie inside the file and be able to hold what the declaration needs (at least its
  uncompressed size, or its size over 1032 when compressed, the most DEFLATE can reach); a file of
  a few hundred bytes declaring 8192 by 8192 is refused with a typed error and nothing allocated.
- **OA-TIFF-030** The Orientation tag is honoured by refusal: absent or 1 (top-left) is read, any
  other value is refused with a typed `Unsupported` error rather than placing terrain wrongly.
- **OA-TIFF-080** A point at exactly +180 or -180 degrees longitude (the same meridian) gets the
  same elevation answer from a tile that holds either alias.
- **OA-TIFF-081** A Float32 `GDAL_NODATA` sentinel is parsed to f32 and compared with the samples
  in that type, so a sample equal to the sentinel is nodata (`-123.456`, `-3.4028235e38`).
- **OA-TIFF-082** A non-finite sample in a file (+/-infinity) is nodata and counted, and a
  bilinear query next to it answers `NoData`, never a known elevation.
- **OA-TIFF-083** A non-finite sample in a `Grid` built by a caller reads as NaN through
  `grid_sample`, and the point and polygon queries treat it as nodata; no query returns
  `Metres(NaN)` or an infinite peak.
- **OA-TIFF-084** A conservative maximum over samples that are non-finite is `Incomplete`
  with those samples counted as nodata, never `Complete`.
- **OA-TIFF-085** A NaN or infinite double in a tag (pixel scale, tie points, transformation) is a bad
  value at the point it is read, not a coordinate.
- **OA-TIFF-086** A `GDAL_NODATA` text that parses to an infinity (`inf`, `1e999`) is refused; only a
  finite number or the text `nan` is a nodata value.
- **OA-TIFF-087** A conservative query whose work (lattice cells times the larger of 1 and the polygon
  vertices, plus the tiles) is over `MAX_QUERY_WORK` is refused with `TooMuchWork` before any cell is
  visited.
- **OA-TIFF-088** The work estimate of a conservative query includes one lookup in each candidate tile
  for every lattice cell, so overlapping tiles raise it; the estimate is never below the work the
  query counts as it runs, and an over-budget query is refused before any cell is visited.
- **OA-TIFF-089** The GeoTIFF vertical units key (4099) is read: metre or absent leaves samples as they
  are, international foot (9002) and US survey foot (9003) are converted to metres with the exact
  factors 0.3048 and 1200/3937, nodata is matched before conversion, and any other unit is refused
  with `GeoRef`. The vertical datum is checked under OA-TIFF-097.
- **OA-TIFF-090** A plain (centre-in-area) polygon query whose cell tests times the polygon vertices are
  over `MAX_QUERY_WORK` is refused with `TooMuchWork` before any cell is visited.
- **OA-TIFF-091** The plain radius query charges its cell tests to `MAX_QUERY_WORK` and adds the
  cells of every tile it scans, so overlapping tiles cannot multiply the work; over the limit it is
  refused with `TooMuchWork` before the cells of the tile that crosses it are visited.
- **OA-TIFF-092** A scan whose bounding box has a bound that is NaN or infinite is refused with a
  typed error; it never scans a widened box.
- **OA-TIFF-093** A grid with fewer than two samples a side, or a lattice that is not finite and
  positive, is refused by the plain queries with `BadGrid` and never panics a point lookup.
- **OA-TIFF-094** A conservative query whose box sits at a lattice index too large to hold is
  refused with `TooManySamples`, not clamped to a box that finds nothing.
- **OA-TIFF-095** The file the fuzzer found overflowing an offset product (committed as a seed) is read
  and queried without a panic.
- **OA-TIFF-096** A file with no declared nodata and any elevation outside -457.2 to 8,991.6 m, after
  unit conversion, is refused as `ImplausibleElevation`. The MSAW floor refuses such a tile whole,
  counts it in `tiles_void_refused`, and reads its cells as no coverage.
- **OA-TIFF-097** A declared vertical datum other than NAVD88 (5703) is refused as `VerticalDatum`; an
  absent datum is accepted.

### Digital Obstacle File (oa-dof)

- **OA-DOF-001** Parses every field of the FAA DOF line format (OAS code and number, verification,
  country, state, city, latitude and longitude with hemisphere, type, quantity, AGL and AMSL feet
  including negative AMSL, lighting, horizontal and vertical accuracy, marking, FAA study number,
  action, Julian date) into struct-of-arrays with the currency date of the file.
- **OA-DOF-002** Positions are exact in 1e-7 degrees for seconds to 0.01, signed by hemisphere;
  degrees, minutes, seconds and hemisphere are range checked, the poles and the antimeridian are
  accepted and anything beyond them is refused.
- **OA-DOF-003** Accuracy codes decode per the README tables to feet and metres (horizontal 1 to 8,
  vertical A to H; unknown, blank and invalid codes decode to none; the MSAW floor uses the bounds of
  OA-DOF-012 instead), and every lighting and marking
  letter of the README has a name.
- **OA-DOF-004** Each field that fails validation, including separator columns, rejects the line
  with a typed error naming the field and the 1-based line; short and over-long lines are rejected
  with their length; Julian dates are checked against the calendar including leap years.
- **OA-DOF-005** Counts physical lines and rejected lines (the kept list is capped, the total is
  not), accepts CRLF and LF and a missing final newline, skips nothing silently, and refuses files
  with a missing or malformed currency line or header as a whole.
- **OA-DOF-006** The bounding-box query returns the obstacles inside a latitude/longitude box with
  inclusive edges and supports boxes that cross the antimeridian.
- **OA-DOF-007** The parser never panics: every truncation, byte replacement and seeded random
  input gives a file or an error, and the accepted columns stay the same length with
  lines = accepted + rejected + header.
- **OA-DOF-008** The real `DOF.DAT` (`OPENATCA_DATA`) parses with no rejected line, the line and
  obstacle counts agree, the per-state and per-country files are subsets whose total falls short by
  under 100 obstacles, and positions are inside the world. Verified by a data run, not in CI.
- **OA-DOF-009** A bounding-box query whose bound is NaN or infinite is refused with a typed error;
  it is never read as 0 degrees or as the whole world.
- **OA-DOF-010** The seconds field is read with checked arithmetic and held under 60.00, at its edges
  (59.99 accepted, 60.00 and 99.99 refused).
- **OA-DOF-011** Lines rejected from any obstacle file are summed at load. A session with any degrades
  MSAW for its whole life as `OBSTACLES REJECTED` with the count.
- **OA-DOF-012** The MSAW floor raises each obstacle's top by the vertical bound of its accuracy code
  (A 3 ft to H 1,000 ft) and reaches it within the horizontal bound (1 to 8: 7 m to 1,852 m, rounded
  up), indexing it in every cell its footprint touches. Code 9, I, blank and an invalid code take the
  largest bounds.
- **OA-DOF-013** An obstacle file is current from its currency date for 56 days. Each cycle compares its
  UTC day with each file; a file not yet in force or past day 56 degrades MSAW as
  `OBSTACLE OUT OF DATE` with the number of such files.

## M1 — ADS-B history input

### JSON (oa-json)

- **OA-JSON-001** Parses exactly RFC 8259: every JSONTestSuite `y_` case is accepted and every
  `n_` case refused (gated on `OPENATCA_DATA/raw/jsontestsuite`, 95 and 188 cases), and a
  hand-written set of valid and invalid texts (leading zeros, `+`, `NaN`, trailing commas,
  single quotes, comments, vertical tab as whitespace, unterminated values) agrees.
- **OA-JSON-002** Every bound is a constant in `Limits` and exceeding it is a typed error with the
  byte offset: input bytes, nesting depth, string bytes (counted on the raw text between the quotes, escapes
  as written, the same on the plain and the escaped path),
  and node count (values plus object keys); a text exactly at a bound is accepted.
- **OA-JSON-003** Numbers are kept as their source text; `as_f64` returns `None` when the value is
  not finite, and `as_i64` returns `None` for a fraction, an exponent or a value outside `i64`
  (`i64::MIN` and `i64::MAX` are accepted).
- **OA-JSON-004** Strings decode the eight short escapes and `\u` including surrogate pairs; a lone
  or mis-ordered surrogate, a bad escape and an unescaped control character are refused with
  their own errors.
- **OA-JSON-005** Invalid UTF-8 anywhere in the input, a byte-order mark, and any non-whitespace
  after the top-level value are refused, the last with the offset of the first extra byte.
- **OA-JSON-006** Duplicate object keys are accepted and all kept in document order; `get`
  returns the last.
- **OA-JSON-007** Nothing recurses: a million nested arrays parse (with the depth limit raised)
  and are walked without overflowing the stack, and the default depth limit refuses them.
- **OA-JSON-009** The document is a flat arena in document order; `elements`, `members`, `get`,
  `skip` and the kind accessors give the right nodes for nested arrays and objects, and queries
  of the wrong kind or an out-of-range index return empty or `None`.
- **OA-JSON-010** No input panics: every prefix of a sample and 20 000 seeded random byte
  mutations give a document or an error.

### Tar archives (oa-tar)

- **OA-TAR-001** Reads ustar entries with prefix names, directories, empty files and data padded
  to 512-byte blocks, and finds the end-of-archive marker.
- **OA-TAR-002** A sequence of readers is one stream: splitting the archive at every byte offset
  into two parts, and into parts of one byte and zero bytes, gives the same entries.
- **OA-TAR-003** If the stream ends early, at any byte offset, the reader returns a typed
  `Truncated` (offset, stage, entry, declared size, data present) after the complete entries,
  never an error and never a panic; a stream ending between entries without the end marker, or
  inside the marker, is also `Truncated`; the reader stays finished.
- **OA-TAR-004** GNU long names (type `L`), PAX `path` overrides and ignored keys, skipped PAX
  global headers, and GNU base-256 sizes are read.
- **OA-TAR-005** A size over the entry limit, a name over the name limit, a long-name or PAX record
  over the metadata limit, a bad checksum, a non-octal size, a non-UTF-8 name, a negative
  base-256 size and data after a lone zero block are each refused with a typed error carrying
  the offset, and the reader then refuses further calls.
- **OA-TAR-006** Entry data the caller did not read is skipped; link, device and directory entries
  carry no data whatever the size field says.
- **OA-TAR-007** A reader error is reported with the stream offset and an interrupted read is
  retried.
- **OA-TAR-008** Seeded random byte damage and garbage of several lengths never panic.
- **OA-TAR-058** One `next_entry` call consumes at most `max_meta_records` long-name, long-link
  and PAX header records (zero-length ones included) and `max_meta_total_bytes` of their
  content; a chain longer than either is refused with a typed `TooManyMeta` error carrying the
  offset and the reader then refuses further calls, so a caller never waits on an unbounded run
  of extension headers. The default ceilings are 64 records and 1 MiB.
- **OA-TAR-059** A pending PAX `size` override applies only to the next header that is not an extension
  record: a long-name, long-link or PAX record that follows keeps the size in its own header.

### ADS-B history (oa-adsb)

- **OA-ADSB-001** A trace row with every column and an aircraft object decodes to the right time
  (base plus offset, to the millisecond), position (1e-7 degree), barometric and geometric
  altitude, ground speed (0.1 kt), track (0.1 degree), vertical rate, source type, callsign,
  squawk, category, `nic`, `nac_p`, `nac_v`, `sil`, `sil_type`, `version`, `gva` and `sda`;
  a row without an object has those fields absent.
- **OA-ADSB-002** Each flag bit (stale, new leg, rate is geometric, altitude is geometric) is read
  as readsb writes it; a geometric altitude is reported as geometric and not as barometric;
  `"ground"` sets the ground flag; null altitude, speed, track and rate are absent.
- **OA-ADSB-003** All 14 readsb source types are recognised by name in readsb's order; rows from
  files before 2022 (7 to 9 columns) decode with the source absent; extra columns are ignored.
- **OA-ADSB-004** Aircraft-object fields are range checked (bit-field widths) and trailing spaces
  are removed from callsigns; unknown keys are ignored; duplicate keys keep the last; a malformed
  or null known field is left absent and counted (OA-ADSB-025), the row is kept.
- **OA-ADSB-005** Only the rules the position's meaning needs (position range, flags, row shape,
  time) refuse a row, alone, counted under their own reason; the other rows of the trace are kept.
- **OA-ADSB-006** The box (edges inclusive) and the time window (`[from, to)`) are applied while
  decoding; rows outside are counted separately and not delivered; the ZAU box is
  38.5 to 46.5 N, 83.5 to 93.5 W.
- **OA-ADSB-007** A structural error (not an object, missing or malformed `icao`, `timestamp` or
  `trace`, an out-of-range timestamp, a JSON error) refuses the whole trace and leaves the output
  and the counts untouched; a `~` address sets the non-ICAO bit.
- **OA-ADSB-008** A trace over the row limit is refused whole; a row over the column limit and an
  object over the member limit are refused alone.
- **OA-ADSB-009** No trace input panics: every prefix of a sample and 5 000 seeded random byte
  mutations give reports or an error, and every kept report is in range.
- **OA-ADSB-010** The OAF1 payload (`docs/ADSB_PAYLOAD.md`) round-trips and has the documented
  layout: header, 80-byte little-endian records (`ADS3`: the last byte NIC_baro plus one, 0 absent; `ADS2`: that byte reserved).
- **OA-ADSB-011** A payload with a wrong length, magic, record length, reserved field, count or a
  record value out of range is refused and appends nothing; the encoder refuses an empty or
  out-of-range row range and more than the per-frame maximum.
- **OA-ADSB-012** The summary counts distinct aircraft, reports with `nac_p`, and those with
  `nac_p` of 8 or more, and finds position jumps (a pair the speed rule of OA-ADSB-028 calls
  impossible and at least 0.5 NM apart) between consecutive reports of one aircraft in time order,
  exempting a report
  that starts a new leg and counting closer pairs separately as noise; input order does not
  matter.
- **OA-ADSB-013** Scanning a day archive decodes gzip and plain trace files, skips other entries,
  counts and names a corrupt gzip and a JSON error without stopping, delivers one batch per
  trace with reports, and applies the time window.
- **OA-ADSB-014** An archive split into parts gives the same result as the whole; the first part
  alone ends in a typed truncation after delivering every complete trace before the cut; a sink
  error stops the scan.
- **OA-ADSB-015** `oa-adsb-clip` writes OAF1 MESSAGE frames sorted by time whose receive time is
  the first report's time, honours `--box`, `--from` and `--to` (Unix seconds or ISO UTC),
  reports truncation and exits 3 unless `--allow-truncated`, writes only frames to standard
  output with `--out -`, and exits 2 on bad arguments and 1 on an unreadable part.
- **OA-ADSB-016** On the real first part of an adsb.lol day archive (`OPENATCA_DATA/raw/adsblol`;
  the first 8 MiB, or all of it with `OPENATCA_ADSB_FULL`) no trace is refused and no row is
  rejected, reports are kept in the ZAU box, and under 0.1 % of consecutive pairs are position
  jumps; the test prints the counts. Verified by a data run, not in CI.
- **OA-ADSB-017** `oa-adsb-clip` starts a new frame when the next report is at least
  `--frame-ms` (default 1000) after the frame's first report, stamps each frame with its first
  report's time, and writes every report exactly once and in time order whatever the span.
- **OA-ADSB-018** `--frame-ms` outside 1 to 60000, or not a whole number, is refused with exit 2
  and the usage line; 1 and 60000 are accepted.
- **OA-ADSB-019** The frame splitter ends a frame at the span (a report exactly one span later
  starts the next) or at 60 000 reports, clamps the span to 1 to 60000 ms, and its ranges are
  contiguous, non-empty, in order and cover every report once.
- **OA-ADSB-020** A clip frames reports with any grouping, including the earlier one of up to
  60 000 reports per frame, and `decode_payload` gives the same reports in the same order.
- **OA-ADSB-021** The `ADS2` payload carries the measurements (wind speed and direction, true and
  indicated airspeed, Mach, magnetic and true heading, outer and total air temperature, roll, track
  rate) in 80-byte records at the documented offsets, round-trips them, and refuses a record whose
  direction, heading or roll is out of range.
- **OA-ADSB-022** An `ADS1` payload as the first clips wrote it still decodes, with the measurements
  absent and its own rules (64-byte records, zero bytes after offset 57, up to 60 000 records).
- **OA-ADSB-023** The measurements are read from the aircraft object (and indicated airspeed and roll
  from the row's own columns, the object overriding), are per observation and never carried to a row
  without them.
- **OA-ADSB-024** A malformed or out-of-range measurement is left absent and counted once per row in
  `Stats::bad_measurements`; the row is still kept; 360 degrees wraps to 0.
- **OA-ADSB-025** A row keeps its position when a field other than time, position, shape or flags is
  unknown, malformed, out of range or null: an altitude, speed, track, vertical rate, an object
  field (callsign, squawk, category, NIC, NACp, NACv, SIL, GVA, SDA, version, a non-object or
  oversized object) is left absent, an unknown source type becomes `unknown` and an unknown
  `sil_type` name becomes `unknown`, flag bits above the four readsb defines are cleared. Each
  occurrence is counted per field and per value (`Stats::unknown_fields`, `Stats::unknown_values`
  for the first 32 distinct pairs, the rest in `unknown_overflow`); counts add across traces. Flags
  that are null, not an integer or above 255 still refuse the row, because they say whether the
  position is current and continuous.
- **OA-ADSB-026** Rows of a trace whose address is 0x000000 or 0xFFFFFF (misconfigured
  transponders, shared by unrelated aircraft) are counted in `Stats::reserved_address` and not
  output; the same digits with the non-ICAO mark are an ordinary identifier.
- **OA-ADSB-027** `decode_payload_lenient` keeps the readable records of a payload and counts the
  rest (position or flags out of range dropped; unknown source kept as `unknown`; bad measurement
  kept absent; reserved byte ignored) and a wrong header or length still refuses the whole payload;
  `decode_payload` stays strict and gives the same reports on a clean payload. The `ADS1` and
  `ADS2` layouts are unchanged.
- **OA-ADSB-028** `jump_verdict` decides whether a displacement is possible from the distance, the
  time gap, the emitter category and the reported ground speeds: not over the category's hard cap
  (1,000 kt ordinary and reserved codes, 2,000 kt high-performance, unmanned and no-information,
  4,088 kt space), consistent with a reported ground speed (at most 1.2 times the larger plus 40 kt plus 2 kt
  per second of gap), and under the class ceiling when no ground speed is given. A 900 kt aircraft
  reporting 900 kt is plausible; a 450 kt aircraft that jumps 2,782 kt is not; a displacement
  within the position allowance is always plausible.
- **OA-ADSB-029** The emitter category the jump rule uses comes from `category_observe`: an ordinary
  class is taken at once, a cap-raising one (`A0`, `A6`, `B0`, `B6`, `B7`) only after three
  consecutive printed categories agree, and a reserved code is ignored and never raises the cap above
  the ordinary one. The summary applies it, and a report that is itself a jump does not count.

- **OA-ADSB-150** The hard cap of an emitter category is 2,000 kt for `A0`, `A6`, `B0`, `B6` and no category
  (never below a configured ordinary cap), 4,088 kt for `B7`, and the ordinary cap for every other code, reserved
  codes included; the no-speed ceiling is 600 kt for `A1` and `A7`, 450 kt for `B1` to `B4`, 800 kt for `A2` to
  `A5` and `B6`, 200 kt for `C1` to `C3`, 4,088 kt for `B7` and 2,000 kt for every other code.
- **OA-ADSB-151** A pair beyond the position allowance whose time gap is not a positive number (NaN, zero,
  negative) or whose distance is not a number is a jump of the cap kind; within the allowance it is plausible
  whatever the gap; the allowance widens the cap and the ceiling alike.
- **OA-ADSB-152** With a ground speed on either or both reports, a displacement is plausible up to 1.2 times the
  larger speed plus 40 kt plus 2 kt per second of the gap and not beyond it, whatever the class ceiling; the hard
  cap still applies first, and with no ground speed the class ceiling applies.
- **OA-ADSB-153** `is_jump` is true exactly when `jump_verdict` is not `Plausible`.
- **OA-ADSB-154** Every field of an `ADS2` record (geometric altitude, vertical rate, category, NIC, NACp, NACv,
  SIL, SIL type, version, GVA, SDA and the rest) is encoded at its documented offset and decoded back unchanged.
- **OA-ADSB-155** Every field of an `ADS1` record that the layout has decodes unchanged, the measurements of
  the later layout are absent, and a non-zero reserved byte is counted and ignored.
  The trace's `nic_baro` is read as 0 or 1, and a value outside that, or a null, is counted by field.
- **OA-ADSB-156** A payload of exactly the most records of its layout is accepted and one more is refused; the
  length must be exactly header plus count records; `encode_payload` writes `to - from` records and refuses
  an empty, reversed or past-the-end range and one over the most; `frame_ranges` starts a frame at the first
  report that is a full span after the frame's first, or after the most rows, and clamps the span to 1 to 60000 ms.
- **OA-ADSB-157** A record with an unknown source, a bad measurement and a set reserved byte at once is kept,
  and each of the three counts shows it; any two of them show as two.
- **OA-ADSB-158** Unknown values are counted per field and per value, cut at 24 bytes on a character boundary,
  kept for 32 distinct pairs with the rest in the overflow count; adding two `Stats` sums every count and merges
  their value tables (a pair both have is summed, one the table cannot hold goes to the overflow count).
- **OA-ADSB-159** The archive scan counts trace and other entries (a cut entry is not a trace entry), keeps
  at most 16 refusal messages while counting every refusal, refuses an entry over the trace size limit unread,
  and applies the gzip ratio limit only above 1 MiB of output.
- **OA-ADSB-160** `parse_iso` reads `YYYY-MM-DDTHH:MM:SSZ` to the exact Unix second and refuses an out-of-range
  month, day, hour, minute or second (a leap second 60 is the next minute) and any other shape.
- **OA-ADSB-173** An `ADS3` payload (the magic the writer uses) carries NIC_baro in byte 79 as NIC_baro plus one (0
  absent, 1 for 0, 2 for 1) and reads it back; a byte above 2 is counted as a reserved byte and NIC_baro is absent. An
  `ADS2` payload (an older clip) reads with NIC_baro absent, and a non-zero byte 79 under `ADS2` or `ADS1` is counted as a
  reserved byte and is never read as NIC_baro. A reader of `ADS1` and `ADS2` only refuses an `ADS3` payload by its magic.
- **OA-ADSB-161** The clip command line reads every flag (`--out`, `--box`, `--from`, `--to`, `--frame-ms`,
  `--allow-truncated`, `--help`, `-h`, parts), with times as Unix seconds or ISO, and refuses a missing value, an
  unknown option, a bad box, a frame span outside 1 to 60000 ms, a missing output or no parts.

- **OA-ADSB-162** A command-line date is refused unless its day exists in its month (28 or 29 days in
  February by the Gregorian leap rule, 30 in April, June, September and November) and every field is
  plain digits, with no sign.
- **OA-ADSB-170** The supported speed envelope `SPEED_ENVELOPE_KT` is the highest hard cap of any category
  (4,088 kt) and `SPEED_ENVELOPE_MPS` is the same in metres per second.
- **OA-ADSB-171** A payload record whose report time is before 2000-01-01T00:00Z or at or after
  2100-01-01T00:00Z (`TIME_MIN_NS`, `TIME_MAX_NS`) is dropped and counted (`dropped`, `bad_time`); the strict
  decoder refuses the payload.
- **OA-ADSB-172** The trace decoder refuses and counts (`REJ_TIME`) a row whose absolute time (base plus offset) is
  outside `TIME_MIN_NS..TIME_MAX_NS`, so every row it produces is one the payload reader accepts.
- **OA-ADSB-174** Bounded public V2 snapshots retain full source identity and available quality fields, estimate source time only from envelope time minus explicit position age, count every exclusion, and never fall back to a historical position. Required source arrays follow the V2Response_AcItem schema; contradictory source flags cannot be admitted as direct ADS-B.
- **OA-ADSB-175** Snapshot decoding refuses oversized structures, row arrays, inconsistent counts, duplicate keys and invalid or sealed envelope timestamps before admitting rows; sealed row timestamps are separately dropped and counted.
- **OA-ADSB-176** A squawk is read once, in `oa-adsb`, as four octal digits: `7700` is code 0o7700. A
  value with a digit 8 or 9 or above 7777 is no code and is counted as `squawk_invalid`; the position
  is kept and tracked without a code. Every reader of a squawk uses this conversion.
- **OA-ADSB-100** (proof) The record decoder, for every `ADS2` record (80 octets) and every `ADS1` record
  (64 octets), never panics or overflows; a record it keeps has a position inside +-90 and +-180 degrees,
  a source type that is absent, known or `unknown`, and anomaly bits among the three that exist.
- **OA-ADSB-101** (proof) For every byte string of up to 176 octets the payload header check never panics, and
  a header it accepts has a length of exactly header plus count records; for a payload with a valid header and 4
  records of either layout (the record decoder and the column append taken as their stated contracts),
  `decode_payload_lenient` and `decode_payload` never panic or overflow, kept plus dropped equals the
  records, each anomaly count is at most the kept records, and the strict decoder reports only a record
  below the count.
## Weather aloft (oa-grib2)

GRIB Edition 2 decoder for NOAA RAP and HRRR winds and temperatures aloft, written from the WMO
Manual on Codes (FM 92 GRIB) and NCEP's public GRIB2 documentation. Pure core; not yet wired into
`oa-replay`.

- **OA-GRIB-001** Reads sections 0 to 8 of GRIB Edition 2: several messages back to back in one
  file, several fields in one message (sections 4 to 7 repeated, section 3 optionally omitted so
  the previous grid holds), and the local-use section is skipped.
- **OA-GRIB-002** Every input is bounded and inconsistent input is refused with a typed error:
  message length (`MAX_MESSAGE_BYTES`), grid points (`MAX_GRID_POINTS`, `MAX_MESSAGE_POINTS`),
  fields per message (`MAX_FIELDS_PER_MESSAGE`), section lengths, section order, end marker
  `7777`, truncation, a point count that disagrees with the grid, and group lengths that do not
  add up. Damage to the message framing stops the file walk and is reported without losing the
  messages before it.
- **OA-GRIB-003** Grid template 3.30 (Lambert conformal) is read on a spherical earth. The
  projection maps latitude and longitude to fractional grid indexes and back (round trip under
  1e-6 of a cell, both hemispheres, tangent and secant cones), the first grid point maps to
  index (0, 0), and grid length at LaD is carried to the map plane.
- **OA-GRIB-004** Grid template 3.0 (regular latitude/longitude) is read, with the stated far
  corner checked against Ni, Nj and the increments; longitude wraps on a global grid.
- **OA-GRIB-005** Anything else is refused with its own typed error: scanning modes other than
  0x00 and 0x40, earth shape codes other than the spherical 0, 1, 6 and 8, and grid templates
  other than 3.0 and 3.30.
- **OA-GRIB-006** Product templates 4.0, 4.1, 4.8 and 4.11 give parameter (named for TMP, RH,
  UGRD, VGRD, VVEL, HGT and PRES; the raw discipline, category and number are always kept), fixed
  surface type and scaled value (isobaric in Pa, height above ground in m), reference time and
  forecast lead; other templates are refused.
- **OA-GRIB-007** Data representation template 5.0 (simple packing) decodes exactly
  `(R + X * 2^E) / 10^D` for every bit width from 0 to 32, and a field of zero bits per value is
  constant.
- **OA-GRIB-008** Template 5.2 (complex packing) decodes groups of any width and length from
  the group tables (NG entries in each table, the last length taken from the template), and
  honours missing-value management 1 and 2 for single points and for whole groups.
- **OA-GRIB-009** Template 5.3 (complex packing with spatial differencing) decodes orders 1 and 2
  with descriptors of any width and a negative minimum; with missing-value management the
  differencing runs over the non-missing points only.
- **OA-GRIB-010** Section 6 indicators 0 (bitmap follows), 254 (previous bitmap) and 255 (none)
  are honoured; the number of set bits must equal the number of data values; missing points are
  NaN and counted.
- **OA-GRIB-011** Data representation templates other than 5.0, 5.2, 5.3 and 5.40 (5.41 PNG,
  and the unassigned numbers) are refused with `UnsupportedPacking(template)`; the message is
  recorded as skipped and the next message of the file is still decoded.
- **OA-GRIB-012** Bilinear interpolation at a latitude and longitude reproduces a bilinear
  field exactly, returns nothing outside the grid or when any of the four surrounding points is
  missing, and wraps across the seam of a global grid.
- **OA-GRIB-013** Earth-relative wind at a point: when the resolution and component flags say
  u and v follow the grid axes, they are rotated by the Lambert convergence angle
  `n (lon - LoV)`; the rotation is checked against true east and north found independently by
  projecting small steps, and against the sign convention on both sides of the orientation
  longitude. A grid whose components are already east and north is left alone.
- **OA-GRIB-014** The `.idx` inventory parser reads `msg:offset:d=YYYYMMDDHH:VAR:level:forecast:`
  lines including `N.M` message numbers for several fields in one message, refuses malformed or
  non-increasing lines and over-long input, finds rows by variable and level, and gives the
  inclusive byte range of a message.
- **OA-GRIB-015** No input makes the decoder panic: every truncation of a message and thousands
  of randomly mutated messages produce a value or a typed error.

- **OA-GRIB-020** `inspect_stream` reads sections 1 to 6 of every field, including fields
  whose packing is not supported, and names the packing template number.

- **OA-GRIB-023** Template 5.40 decodes a hand-built message: the codestream's samples are the
  packed integers and are scaled by `(R + X * 2^E) / 10^D`; a bitmap spreads the values over the
  grid; a field of 0 bits per value is constant and has no codestream.
- **OA-GRIB-024** Template 5.40 refuses what does not hold together: a compression type other than
  lossless, a sample depth or point count that differs from the section, a section that is not 23
  octets, and a damaged codestream (typed `Jpeg2000(error)`); the next message of a file is
  still decoded.
- **OA-GRIB-025** The value count of section 5 is checked against the grid's point count (or the
  bitmap's set bits) before anything is unpacked or allocated, for templates 5.0, 5.2, 5.3 and
  5.40, and the unpackers refuse a count beyond `MAX_GRID_POINTS` when called directly; a message
  claiming 4,294,967,295 values with zero bits each, or one group of that length, is refused with
  a typed error and nothing is sized from the claim.
- **OA-GRIB-050** `oa-grib2` refuses a decoded value that is not finite after scaling with a typed error for
  simple and complex packing; only a point the field marks missing comes out as NaN. The retained
  `crates/oa-grib2/src/tests.rs::scaling_that_leaves_the_f32_range_is_refused` test covers this decoder
  behavior.
- **OA-GRIB-051** A complex-packed field's scratch memory (group tables, packed integers and the
  decoded values) is computed exactly and checked against a cap before anything is allocated:
  one length-one group per point with zero-bit tables and no data is refused when it exceeds the
  cap, and the limits are small enough to test with modelled values. The real RAP, HRRR and GEFS
  fields pass.
- **OA-GRIB-052** The cap is `Limits::scratch_bytes`, default 128 MiB, and does not depend on the
  size of the data section. A 16 Mi-point grid of length-one groups needs 448 MiB and is refused;
  a test builds the same construction at 300,000 points under a 1 MiB cap and sees
  `ScratchBudget` with the exact byte counts.
- **OA-GRIB-053** Scratch is 28 bytes per point-and-group (16 per group, 12 per point): the RAP 130
  grid (151,987 points) needs under 5 MB even with a group per point and HRRR CONUS (1,905,141
  points) 53 MB, so an ordinary field, including a constant one, decodes under the default.
- **OA-GRIB-054** A complex field that declares more groups than points is refused with a typed
  error before its tables are read.
- **OA-GRIB-055** A group width is the width reference plus a 32-bit table entry, added in 64 bits and
  refused as `BadPacking` above 32 bits; no header field is added to or shifted before it is checked.
  The descriptor that overflowed 32 bits (reference 32, delta 0xFFFFFFFF) is the committed fuzz seed
  `fuzz/seeds/grib2/width-overflow.grib2`.
- **OA-GRIB-056** A reference time (and the end of a statistical interval) must be on the Gregorian
  calendar: day within the month (leap years by the 4, 100, 400 rule), hour 0 to 23, minute 0 to 59,
  second 0 to 60; 2023-02-29, 1900-02-29, February 30 and 31 and April 31 are refused, 2000-02-29 and
  2024-02-29 are read.
- **OA-GRIB-057** Product templates 4.8 and 4.11 are decoded and their interval is kept: the end of the
  interval, the number of time ranges and the statistical process (`Field::interval`, `None` for
  templates 4.0 and 4.1). The interval starts at the reference time plus the forecast time.
- **OA-GRIB-058** `peek_info` reads the first field's description from the first bytes of a message
  (through section 5), so an inventory can be checked against a file without reading its data.
- **OA-GRIB-059** Section and message lengths that would wrap an offset are added with checked arithmetic: a damaged length at the
  top of the address space ends the scan or is refused with a typed error, never a panic.
- **OA-GRIB-060** Decoding is bounded by the input's size: one call of `decode_stream` (all its messages together)
  or `decode_message` may decode `work_budget(input bytes)` grid points, 4 Mi plus 64 per input byte. A field
  that does not fit is refused with `Grib2Error::WorkBudget` before any of it is unpacked, so a message that
  declares 16 Mi points in a few hundred bytes (a constant field, a flat codestream) costs nothing. The densest
  real input has 12.9 points per byte; reading the inventory (`inspect_stream`) is not limited.
- **OA-GRIB-061** `wind_at` refuses with `FieldMismatch` unless u is UGRD, v is VGRD, and both share
  the level kind and value, reference time, time unit and forecast time.
- **OA-GRIB-062** A fixed-surface level whose value is missing decodes as absent (`None`), and crosses
  the C ABI as NaN; it is never 0.

## JPEG 2000 decoder (oa-j2k)

JPEG 2000 Part 1 codestream decoder for exactly the profile of NOAA's GRIB2 template 5.40, written
from ITU-T T.800 (08/2002) (`raw/standards/itu-t800`) with no outside code: a raw codestream with
one tile, one component, LRCP, the reversible 5-3 wavelet, no quantization and code-block style 0.
Everything else is refused with a typed error. Pure core.

- **OA-J2K-001** The MQ arithmetic decoder (T.800 Annex C) reproduces the 256-bit test sequence of
  the identical coder in JBIG2 (T.88 H.2) from its published encoding, and decodes what an
  independently written MQ encoder produces over all 19 contexts, with the initial context states
  of Table D.7. Past the end of a segment it is fed 1-bits and never fails.
- **OA-J2K-002** Tag trees (B.10.2) decode a hand-written bit string, and round-trip random trees
  from 1 x 1 to 9 x 9 leaves queried in random order at rising thresholds. Decoding is iterative
  with a bounded depth.
- **OA-J2K-003** Packet headers are read with the bit stuffing of B.10.1: after 0xFF the next byte
  carries seven bits and its top bit must be 0, and a header ending on 0xFF is followed by one
  stuffed byte.
- **OA-J2K-004** The inverse reversible 5-3 transform (Annex F) is integer exact: known vectors
  (including the floor of a negative sum), a single sample of either parity, every length 1 to 40
  at both parities, and 2-D reconstruction with odd sizes and odd image origins over up to 4
  levels, horizontal then vertical as F.3.2 requires.
- **OA-J2K-005** The EBCOT block decoder (Annex D) reproduces what an independently written block
  encoder codes, for all four sub-band orientations (zero-coding contexts of Table D.1), blocks of
  1 x 1 to 64 x 64 and sparse, dense and signed data; more coding passes than bit-planes allow are
  refused.
- **OA-J2K-006** Whole codestreams round-trip exactly: 1 x 1 to 451 x 33 images of 1 to 16 bits
  with 0 to 6 levels, code blocks of 4 x 4 to 1024 x 4, signed samples, odd image offsets,
  one to eleven quality layers, constant and extreme images.
- **OA-J2K-007** Two frozen byte-for-byte codestreams decode to their known samples, and the test
  encoder still produces the first of them.
- **OA-J2K-008** Everything outside the profile is refused with its own typed error: a missing SOC,
  the markers POC, PPM, PPT and RGN (informative TLM, PLM, PLT, CRG and COM are skipped), other
  progression orders, a multiple component transform, code-block styles other than 0, the 9-7
  wavelet, precincts, SOP and EPH markers, quantization other than none, subsampling, several
  components, tiles or tile-parts, bit depth above 16, a missing EOC or bytes after it, and a
  Psot beyond the stream.
- **OA-J2K-009** Packet damage is refused: a packet running past the data, bytes after the last
  packet, and exponents that leave a band no magnitude bit-planes.
- **OA-J2K-010** No input makes the decoder panic: every truncation of a codestream, four thousand
  randomly mutated ones and garbage after valid headers produce an image or a typed error (release
  builds check overflow as well, RULESET E3).
- **OA-J2K-011** Bounds are enforced before allocation: image sides (`MAX_DIM`), samples
  (`MAX_SAMPLES`), code blocks (`MAX_CODE_BLOCKS`), levels, layers and coding passes.
- **OA-J2K-012** COC and QCC override COD and QCD for component 0 in either order; a COC, QCC or
  second COD that names another component or repeats is refused.
- **OA-J2K-013** Tier-1 work (samples visited over all coding passes of all included blocks) is
  counted from the packet headers and refused with `WorkBudget` before any block is decoded when
  it exceeds `work_budget`: at most `3 * (bits + 8)` visits per sample and at most `WORK_FLOOR`
  plus `WORK_PER_BYTE` per byte of tile body, which every real RAP, HRRR and GEFS field passes with
  margin.
- **OA-J2K-050** Magnitude bit-planes are bounded by the SIZ precision at header parse (each
  quantization exponent is at most the sample bits plus the sub-band gain: 0 for LL, 1 for HL and
  LH, 2 for HH), and the inverse lifting uses checked arithmetic, so no coefficient can overflow
  32 bits: an inconsistent stream or an overflowing line is refused with a typed error.
- **OA-J2K-051** A code-block size or a resolution rectangle that would overflow `w * h`, the flag-array size or a row offset, or that
  runs backwards, is refused with a typed error; a coefficient array too short for a row is an error, not a silent stop.
- **OA-J2K-014** The codeword segments a stream could create (code blocks times layers, known from the
  headers) are capped at `MAX_SEGMENTS` (65,536) and the working tables at `MAX_SCRATCH_BYTES` (72 MiB),
  refused before any table is built. Largest real input over 6,068 template 5.40 messages: 58 blocks, 1
  layer, 58 segments, 151,987 samples, 57,485 body bytes. A 32768 x 512 claim with 8 x 8 blocks and 64
  layers is refused as `TooManySegments`.

## M5 — Minimum vectoring and IFR altitudes (oa-mva)

- **OA-MVA-001** Loads one FAA AIXM 5.1 chart message (MVA FUS3, MVA FUS5 or the center MIA
  "TAV") into struct-of-arrays sectors: facility and set taken from the message name, sector id,
  minimum altitude in feet MSL, and vertices stored as exact 1e-7 degrees.
- **OA-MVA-002** A sector holds its exterior ring first and its holes after it; rings are ranges
  of one shared vertex table (closing vertex kept as given) and a hole flag is a bitset.
- **OA-MVA-003** Anything outside the documented accepted structure is refused with a typed
  error naming the element (an upper limit, a curve segment, a second patch or time slice) or
  attribute, and a refused message leaves the model unchanged.
- **OA-MVA-004** A value outside what is accepted is refused naming the field: a unit other
  than FT, a limit reference other than MSL, a coordinate reference other than CRS84, non-planar
  interpolation, a time period that ends, an interpretation other than BASELINE, a sector name
  that is not 1 to 8 letters and digits, an altitude outside 0 to 18,000 ft, a longitude or
  latitude out of range, an odd or short coordinate list, three-dimensional coordinates, and a
  ring that does not close.
- **OA-MVA-005** Every count is bounded by a named constant: file bytes, sectors per chart,
  rings per sector, vertices per ring, sector extent, charts and vertices in the model; a
  duplicate sector in a chart and a duplicate chart are refused.
- **OA-MVA-006** Decimal degrees are converted to 1e-7 degrees with integer arithmetic only;
  more than 7 decimals, signs other than a leading minus, exponents and empty parts are refused.
- **OA-MVA-007** `min_altitude_at` returns the highest minimum altitude of the sectors of the
  requested set that contain the point, with how many contain it, and `None` where no sector
  does; sets are never mixed.
- **OA-MVA-008** Point containment is exact (128-bit integer arithmetic): a point on a sector's
  edge or vertex is inside it, a point strictly inside a hole is outside it, a point on a hole's
  edge is inside it, and a point one unit (1e-7 degree) off an edge is outside.
- **OA-MVA-009** `sectors_within_radius` lists every sector of the set whose polygon (edge or
  interior, holes included) comes within the radius, not only those with a vertex within it,
  using a distance metric that never exceeds the true WGS-84 distance.
- **OA-MVA-010** Queries refuse a latitude or longitude that is out of range or not finite and a
  radius that is not positive, finite and at most 200 nm; an empty model answers `None`.
- **OA-MVA-011** Ring integrity is counted and never repaired: open rings, proper crossings,
  touching edge pairs, zero-width spikes, repeated vertices, zero-area rings, clockwise
  exteriors, and holes outside their exterior.
- **OA-MVA-012** Coverage of a chart is rasterised and reports gaps (uncovered pockets inside
  the union of its sectors) and overlaps (cells claimed by two sectors) with areas, with sectors
  that share an edge neither overlapping nor leaving a gap.
- **OA-MVA-013** Sector labels are read from `pdftotext -raw` text and compared with the XML:
  matched, mismatched, missing from the PDF and extra on the PDF are reported separately.
- **OA-MVA-014** Terrain maxima take only the samples whose centres lie inside the sector
  polygon, count no-data samples separately, and the margin is the minimum altitude less the
  higher of the terrain and obstacle maxima; it is an upper bound when the sector has a nodata
  sample or a missing tile (OA-MVA-075).
- **OA-MVA-015** On the real FAA files (`OPENATCA_DATA/raw/mva`) all 35 messages load with no
  refusal: 423 sectors, 604 rings, altitudes 2,000 to 4,300 ft, and queries at known places answer.
  Verified by a data run, not in CI.
- **OA-MVA-016** On the real files every ring closes, no polygon crosses itself, and there are no
  spikes, zero-area rings or holes outside their exterior. Verified by a data run, not in CI.
- **OA-MVA-017** On the real files no gap between the sectors of a chart is 10 raster cells (about
  0.1 nm2) or larger, and no overlap is 2 nm2 or larger. Verified by a data run, not in CI.
- **OA-MVA-018** On the real files every sector altitude that appears on its PDF plot equals the XML
  value, except the two charts recorded as findings (CVG FUS3 and TOL FUS5); the test requires
  `pdftotext`. Verified by a data run, not in CI.
- **OA-MVA-019** On the real Rockford FUS3 chart (every chart with `OPENATCA_MVA_FULL`) the 3DEP
  terrain and DOF obstacle maxima are found for every sector and every margin is positive. Verified
  by a data run, not in CI.
- **OA-MVA-021** A message named `<FAC>_<SUB>_MVA[_<year>][_v<n>]` (`SAV_LHW_MVA_2022`) loads as
  a sub-area chart of facility FAC with set kind `Sub` and the sub-area kept per sector and per
  chart; the same facility and sub-area twice is a duplicate, another sub-area is not.
- **OA-MVA-022** A message name that is none of the accepted forms (`HLN_MVA_MULTI`,
  `ZLC_GTF_MVA_FUS5`, a malformed edition label, ...) is refused with an error naming it, and
  the model is left unchanged.
- **OA-MVA-023** Sub-area charts are not part of a FUS3, FUS5 or TAV query; `min_altitude_with_sub`
  returns the higher of the set's answer and the facility's own sub-area charts at the point.
- **OA-MVA-024** On the real `raw/mva-zjx` files all 20 messages load, including `SAV_LHW_MVA` as a
  sub-area chart with 17 sectors. Verified by a data run, not in CI.
- **OA-MVA-074** The meridian at 180 degrees east and west is one place: containment, sector
  distance and radius queries give the same answer for a point at +180 and at -180, and a sector
  on either side of the seam is found from either alias (a sector whose own extent crosses the
  seam is refused at load by the extent limit).
- **OA-MVA-075** A sector whose terrain scan met any nodata sample or missing tile is incomplete
  (`terrain_complete` is false) and its margin is kept as an upper bound.
- **OA-MVA-076** A non-finite terrain sample is counted as nodata in the sector scan, never as a
  known elevation; a sector with only such samples has no terrain maximum.
- **OA-MVA-077** Coverage cell areas and overlap extents use the WGS-84 meridian and prime-vertical radii at the
  latitude, within 1e-4 of the exact authalic zone area for a 0.1 degree cell at 45 N.
- **OA-MVA-078** An attribute is matched by namespace and local name: `uom`, `srsName`, `srsDimension`,
  `interpolation` and `indeterminatePosition` are the unprefixed attributes, `id` is `gml:id`, `type` is
  `xlink:type` and `nil` is `xsi:nil`. Any other qualified attribute, such as `x:uom` beside `uom`, and
  any repeat of a qualified name, is refused in either order.
- **OA-MVA-079** A chart whose sectors span more than 180 degrees of longitude (one either side of the
  antimeridian) is refused by the coverage check with an error naming the antimeridian; the extent is
  computed without 32-bit overflow.
- **OA-MVA-080** Every unordered pair of sectors that share a cell is reported as an overlap, however many
  sectors cover the cell (three identical polygons give three pairs of equal area in any order); a cell
  with more than 16 owners, or more than 8 million overlap records, refuses the chart.
- **OA-MVA-081** Rasterising stops as soon as the overlap-record cap is reached (the remaining sectors are
  not painted), and a chart is also refused once its cell visits (one per cell of each sector, so
  overlap repeats count, one per row of a sector's row table and one per row an edge crosses) pass
  `MAX_CELL_VISITS` (40 million, about 6 times the largest real chart's 6.99 million), so the cost of a refusal, and of an accepted chart, is bounded by that budget.
- **OA-MVA-082** Namespace URIs are compared in their expanded form (read with `oa_xml::ns_uri_bytes`), so an
  AIXM, GML, XLink or XSI namespace written with character references loads like the plain one.
- **OA-MVA-083** The ring checks need a number of edge pairs known from the ring sizes (every pair of
  edges of a sector); a sector over `MAX_SECTOR_EDGE_PAIRS`, or a model over `MAX_MODEL_EDGE_PAIRS`,
  is refused with an error before any pair is tested. The real charts are under a quarter of both.
- **OA-MVA-084** The terrain and obstacle scan refuses, with an error, a sector that is not in the model,
  obstacle columns of different lengths, a terrain grid without a valid lattice or shorter than its
  dimensions, and work over `MAX_CLEARANCE_WORK` (rows, edge rows, cells, pair tests, counted before
  they are built); a NaN percentile is NaN.
- **OA-MVA-085** The overlaps of a chart come out in one fixed order: largest first, then by sector name, then
  (two pairs that tie on both) by the sector pair as the model orders the sectors, and the pairs are collected in
  an ordered map, never a hash map, so the report is the same on every run and whatever order the pairs were
  found in. Tested with two pairs that tie on cells and names, collected in every order.

## M2 — Weather inputs

### Aviation Weather Center data (oa-awc)

Built on the captured files in `raw/awc` (18 hourly METAR and PIREP files, snapshots of TAF, SIGMET,
US SIGMET and G-AIRMET); fields and null patterns are recorded in that directory's `SOURCE.md`.

- **OA-AWC-001** Timestamps are strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`, optional fraction of one
  to three digits, years 2000 to 2099); other forms, impossible dates and `:60` are refused.
  Station and aircraft identifiers are 3 to 4 (aircraft type 2 to 4) upper-case letters or digits.
- **OA-AWC-002** A METAR row carries station, observation time, position, altimeter (tenths of hPa),
  temperature and dew point (tenths of a degree), wind (`VRB` coded), gust, visibility in hundredths
  of a mile with the "or more" flag for `"10+"` (strings and numbers both read), flight category and
  the raw text; absent and null fields give the `NONE` sentinels.
- **OA-AWC-003** The altimeter group is read from `rawOb` (`A3014` as inHg times 100, `Q1021` as hPa,
  nothing after `RMK`) and compared with `altim`; compared, disagreeing (over 0.4 hPa), missing and
  no-group records are counted, and a disagreeing row keeps its fields but has its altimeter withheld.
- **OA-AWC-004** Duplicate METARs (same station, observation time and type, as in overlapping hourly
  files) are removed by `finalize_metar`, keeping the greatest receipt time then text; duplicates and
  keys whose copies differ are counted, and the table is identical whatever the order of the files.
- **OA-AWC-005** `altimeter_at(table, station, t, max_age)` returns the latest trusted altimeter at or
  before `t` with its age, never a later one, skipping withheld altimeters, and refuses with a typed
  error an unknown station, no observation yet, no trusted altimeter, or an age over `max_age`.
- **OA-AWC-006** `indicated_altitude_ft` converts pressure altitude and a setting in hPa to indicated
  altitude with the ISA relation (identity at 1013.25 hPa; about 270 ft at 1023.1 hPa), and returns
  nothing for a setting or altitude outside its bounds.
- **OA-AWC-007** A METAR record that is not an object, lacks a required field, has a bad identifier,
  time, type or code, or a value out of its bound is refused alone, appends nothing and is counted by
  reason; the other records of the file are kept.
- **OA-AWC-008** A file that is not valid JSON, not an array, or holds more records than the limit is
  refused whole with a typed error and leaves the table and counts unchanged; a file that would
  exceed the table row limit is refused before anything is appended.
- **OA-AWC-009** A PIREP row carries time, position, flight level (hundreds of feet; none for during
  descent or climb, OA-AWC-021), aircraft type, temperature, wind, and two icing and two turbulence layers with
  coded intensity, type and frequency; a reversed base and top, an unknown code or a flight level over
  600 is refused and counted; duplicates are removed and counted.
- **OA-AWC-010** International SIGMET records give a polygon (one ring, or several for `AREAS`) in
  degrees, base and top in feet with absent ends open, and validity times; a ring of under three
  points (other than the one-coordinate `AREA`, OA-AWC-018), an unknown geometry or a base above
  the top is refused and counted.
- **OA-AWC-011** US SIGMET/AIRMET records take the base as the smallest `altitudeLow*` and the top as
  the largest `altitudeHi*` given, and the creation time as the issue time.
- **OA-AWC-012** G-AIRMET records read text coordinates and hundreds-of-feet altitude text into feet,
  `SFC` as 0, a base of `FZL` as a flag, the freezing-level band and level, validity from `validTime`
  to `expireTime`, and refuse a bad altitude text or a base above the top.
- **OA-AWC-013** Duplicate hazard areas across snapshots are removed and counted independently of file
  order; `active_hazards_at` selects the rows valid at a time; `hazard_covers` tests a point and an
  optional altitude against the rings (open bounds, antimeridian longitudes, and a line covers nothing).
- **OA-AWC-014** TAF records give a header (station, issue, validity, position) and periods (change
  group, probability, wind, gust, visibility, lowest broken or overcast ceiling, and a ceiling-unknown flag when such a layer has no base); a
  period with an
  end before its start refuses the whole forecast; duplicate issuances are removed and counted.
- **OA-AWC-015** No input panics: every prefix of a sample for each product and 400 seeded random byte
  mutations of each give tables or typed errors.
- **OA-AWC-016** On the real captured files (`OPENATCA_DATA/raw/awc`) every file parses, every
  METAR, PIREP and TAF record is accepted, every hazard record is accepted or refused for
  `reversed-band` only (any other refusal fails the test, and each refused record is printed), a
  point never disagrees with its `rawSigmet` position, `altim` and `rawOb` never disagree,
  de-duplication counts balance, and at least 90 % of the stations in the ZAU box have a trusted
  altimeter in at least 95 % of the hours; the test prints the counts. Verified by a data run, not
  in CI.
- **OA-AWC-017** The retained `oa_awc::summary::scan_dir` API scans the supplied directory, parses recognized
  files by name, and returns record, refusal, duplicate, altimeter-cross-check, station-availability,
  refused-file and skipped-name results. `summary_scans_a_directory_and_reports` covers this API.
- **OA-AWC-018** An international SIGMET `AREA` with exactly one coordinate is accepted as a point
  hazard (`GEOM_POINT`, one vertex) that covers nothing; an `AREA` of two coordinates, and a
  one-coordinate area from any other product, is refused as `bad-geometry` (the AWC API schema
  documents no other meaning); `describe_hazard_refusals` lists each refused record of a file.
- **OA-AWC-019** A point's coordinate is compared with the position `rawSigmet` states after
  `OBS AT` or `FCST AT` (minutes or whole-degree form, optional time); checked and disagreeing
  points are counted, and a disagreement is never a refusal.
- **OA-AWC-020** `point_hazards_near` returns the point hazards within a caller-chosen great-circle
  distance of a position (and, optionally, whose altitude band contains an altitude), across the
  antimeridian; it returns nothing for a negative or non-finite distance and never returns areas.
- **OA-AWC-021** A PIREP with flight-level type `DURD` or `DURC` has no single flight level whatever
  `fltLvl` says: the level is stored as none and `pirep_alt_ft` gives none; its layers are kept.
- **OA-AWC-022** The scan reads each file with a length check and a capped read (`MAX_FILE_BYTES`, the
  `oa-json` input limit); a larger file is listed as refused whole without being read.
- **OA-AWC-023** `point_hazards_near` measures the WGS-84 geodesic distance (`oa-geo` inverse), not a spherical one.
- **OA-AWC-024** The ISO timestamp parser's calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that
  do not exist in the month (29 February of a non-leap year, day 31 of a 30-day month); hour 24 is refused.
- **OA-AWC-025** A TAF period with a broken or overcast layer that has no base sets
  `FLAG_CEILING_UNKNOWN`; it is never read as no ceiling. The lowest known base is kept.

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

## M3 — ASTERIX codecs (oa-asterix)

Encoder and decoder for EUROCONTROL ASTERIX category 021 (ADS-B target reports, Ed 2.7), 048 (monoradar
target reports, Ed 1.32) and 062 (system track data, Ed 1.21), written from the specifications (Part 1
Ed 3.1 for the general structure). A generic core (data block, FSPEC, item kinds, driven by one constant
UAP table per category) and a typed layer for the items the tracker needs; every other item round-trips as
raw bytes. The decisions where the specification leaves room are listed in the `wire` module docs.

- **OA-AST-001** A data block is CAT, a two-octet LEN that counts the header and every record (at most
  65 535), and records that tile the block exactly; several blocks in one buffer decode one after another,
  and a stream whose last block is cut short is refused.
- **OA-AST-002** The FSPEC is read and written bit 8 first with the LSB as FX: FRN 1 to 7 in the first
  octet, 8 to 14 in the second, and so on; the encoder writes the shortest FSPEC and sets FX only between
  octets.
- **OA-AST-003** Every item kind (fixed, extended, repetitive, explicit-length SP and RE, compound with
  extended and repetitive subitems) is walked from its constant table entry, and the untyped items of a
  record come back as exactly the bytes that were put in.
- **OA-AST-004** A block that is shorter than its header, has a LEN below three or past the input, holds no
  record, or is of a category other than 021, 048 and 062 is refused with a typed error naming the
  category and byte offset; an error in the second record names record index 1 and a stream-absolute
  offset.
- **OA-AST-005** An FSPEC that is empty, ends with an all-zero octet that is not the only one, runs past
  the block or past the longest FSPEC the UAP can address, sets the bit of a slot the UAP leaves unused
  (CAT062 FRN 2 and 29 to 33, CAT021 FRN 43 to 47), or omits the data source identifier is refused.
- **OA-AST-006** An item whose FX chain does not end inside the record or within 32 octets, a repetitive
  item with a factor of zero or that runs past the block, an explicit-length field shorter than two octets
  or past the block, a compound item with no subitem, with a subitem the category does not define (naming
  the subitem), with FX on its last defined primary octet or (in an item decoded into fields) with a trailing all-zero
  primary octet, and a fixed item or subitem cut short are refused with the item number and byte offset.
- **OA-AST-007** A bit that the specification fixes to zero (a spare bit) is refused in every fixed and
  extended item and compound subitem whose table entry lists it, at the extension the specification puts it
  in (bits that are assigned in another extension of the same item are accepted); reserved enumeration
  codes are accepted.
- **OA-AST-008** A CAT021 record built by hand from the specification (data source, target report
  descriptor, high-resolution position, target address, quality indicators with an extension, Mode 3/A,
  flight level) decodes to the expected values and encodes to the expected bytes, the bytes derived from
  the LSBs in the test.
- **OA-AST-009** The same for a CAT048 record (time of day, descriptor, polar position, Mode 3/A, flight
  level, plot characteristics, aircraft address and identification, track number, Cartesian position, track
  status).
- **OA-AST-010** The same for a CAT062 record (time, WGS-84 and Cartesian position, velocity, Mode 3/A,
  aircraft derived data with address, identification and selected altitude, track number, track status,
  system track update ages, measured flight level, geometric altitude, rate of climb).
- **OA-AST-011** `encode(decode(bytes))` equals the bytes for every block the decoder accepts, and
  `decode(encode(record))` equals the record, for blocks with every typed item and every untyped item.
- **OA-AST-012** Untyped items, including SP and RE and compound, repetitive and extended items, are
  written back in FRN order to the same bytes whatever order they are given in.
- **OA-AST-013** The unit LSBs are named constants that cite the specification section; positions convert
  between raw counts and 1e-7 degree with at most half an LSB of error and the count survives the round trip
  through e-7 degree exactly; times convert between 1/128 s counts and milliseconds.
- **OA-AST-014** The encoder refuses a value that does not fit its element, a character outside the
  six-bit set, a latitude beyond 90 degrees, an item given twice, a raw item that is not exactly one
  well-formed item or whose slot does not exist, an empty block, too many records and a block over 65 535
  octets, with the record, item and kind.
- **OA-AST-015** Truncating every block of the corpus at every byte never panics: with LEN left alone every
  cut is refused, and with LEN made to match every cut is refused except those on a record boundary, which
  are valid blocks.
- **OA-AST-016** 4000 random mutations of the corpus (and 4000 arbitrary byte strings) never panic, and
  every mutation that is accepted re-encodes to exactly the bytes it was decoded from.
- **OA-AST-017** The bounds are named constants (block length 65 535, records per block, extension chain 32,
  repetitions 255, primary subfield 8) and hold at the edge: a block of exactly 65 535 octets and 255
  repetitions are accepted, one more is not.
- **OA-AST-018** Six-bit characters code A to Z, space and 0 to 9 and nothing else (six octets of zero in an
  identification are the one exception, see OA-AST-026); a latitude of exactly
  +-90 degrees is accepted and one count more is refused.
- **OA-AST-021** A refusal renders as text naming the category, the record, the data item (and subitem) and
  the byte, and leaves out the parts that do not apply.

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
- **OA-SIM-012** The ghost transform adds an aircraft with a new address on a straight track at the stated
  speed and track, labels exactly those rows, and leaves every original row intact and in order.
- **OA-SIM-013** The drift transform moves the victim's reports in the window by the stated rate times the
  elapsed time along the stated bearing, labels exactly those rows, and changes nothing else.
- **OA-SIM-014** The replay transform copies the victim's reports of a window shifted later in time, under
  the victim's or another address, with the original positions, and labels them.
- **OA-SIM-015** The duplicate-address transform re-sends a donor aircraft's reports under the victim's
  address and labels them; the victim's and donor's own rows are unchanged.
- **OA-SIM-016** Every spoof transform refuses an address already present (ghost), an address past its
  width, a non-positive interval, shift or window, a victim or donor without reports and equal victim and
  donor, with a typed error.
- **OA-SIM-017** Transforms compose, and a detector's flags score against the labels as a confusion matrix
  (true and false positives and negatives, and per attack kind) whose cells sum to the row count.
- **OA-SIM-018** On a real ZAU clip a terminal and an en-route radar produce plots whose CAT048
  output decodes, with a detection rate within one percentage point of the profile's. Verified by a
  data run, not in CI.
- **OA-SIM-019** The `oa-sensorsim` binary writes the plots (CSV and CAT048) of an OAF1 clip, gives the same
  bytes for the same arguments, and refuses to run without the bias, coverage and split parameters.
- **OA-SIM-020** Reading a clip drops only a record that cannot be read (position or flags out of range) and
  counts it; the other records of its frame are kept.
- **OA-SIM-021** A ghost or drifted position is checked as a geographic position: latitude within 90 degrees
  (a count past it is refused, for the start and for every row of the track) and longitude within 180, as a
  typed `BadSpoof`; the pole and the antimeridian are accepted.
- **OA-SIM-022** A ghost whose duration (`(count - 1) * interval`, in milliseconds and in nanoseconds) or last
  timestamp does not fit in `i64` is refused with the typed `BadSpoof` before any row is made.
- **OA-SIM-023** Reading a clip that ends inside a frame (a partial header or a partial body) keeps the valid
  frames and counts the partial frame with the frames that did not decode.
- **OA-SIM-024** Encoding a plot whose azimuth is not finite or is outside 0 to 360 degrees, or whose range is
  not finite, is refused with a typed error; it is never encoded as north or zero. 360 degrees wraps to 0.
- **OA-SIM-025** Encoding a Mode A code above 0o7777 (other than the absent marker) is refused with a typed
  error; the code is never masked to its low 12 bits.
- **OA-SIM-026** A detection whose measured range or azimuth is not finite (an oversized profile sigma) gets
  no plot and is counted in `non_finite`.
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
- **OA-SIM-032** A drift window across the whole time range does not overflow in the elapsed time.
- **OA-SIM-033** `adsb_error` gives a position bias to round(`bias_fraction` * N) of the N distinct addresses and a
  latency to round(`lag_fraction` * N), chosen by a seeded shuffle, exactly for every seed; the two sets are chosen
  independently.
- **OA-SIM-034** A biased aircraft's reports are offset from the truth by `bias_mult` times one bound per aircraft, in a
  direction fixed per aircraft.
- **OA-SIM-035** A row with no usable NACp takes `bias_fallback_bound_m` as its bound where the aircraft has no usable NACp at all.
- **OA-SIM-036** A lagged aircraft's report at time t carries the truth position and velocity of time t - L (whole
  milliseconds), stamped at t.
- **OA-SIM-037** Each lagged aircraft's L is constant and within `[lag_min_s, lag_max_s]`.
- **OA-SIM-038** Each output row carries the label bits (`ERR_BIAS`, `ERR_LAG`) of the errors its aircraft has; a row
  with no bits is the truth at its time.
- **OA-SIM-039** The output depends only on the truth, the base reports and the parameters, and changes with the seed.
- **OA-SIM-040** With no error the output is the truth at the base reports' times and addresses, every other field
  copied, and rows the truth cannot answer are counted as dropped.
- **OA-SIM-041** A fraction outside 0 to 1, a negative or non-finite multiple, bound or latency, an inverted latency
  range or a latency above `MAX_LAG_S` is refused with `BadSpoof`.
- **OA-SIM-043** A biased aircraft's magnitude uses one bound for all its rows: the median (upper middle) of its usable
  NACp bounds, so a NACp that changes in flight does not change the offset.
- **OA-SIM-044** With both fractions at one half, the biased and the lagged sets differ, for each of five seeds.
- **OA-SIM-045** A generated row's time is its base row's time rounded to the nearest whole millisecond, exactly.
- **OA-SIM-046** A lagged row's altitude and vertical rate are the truth's at t - L where it has them, else blank; its
  geometric altitude is blank.
- **OA-SIM-047** Rows left out are counted in total and by the label their aircraft would have carried; the counts add
  up with the rows kept.
- **OA-SIM-049** A lagged row whose time t - L the truth cannot answer is the truth at t stepped back along its
  velocity by L (counted as extrapolated, by label and by reason, with its altitude and vertical rate blank), and is
  left out only when the truth cannot answer at t or its velocity is not finite. Base columns of different lengths
  (including `nac_p`) are refused.
- **OA-SIM-048** Per-report noise is seeded, independent per row, and per axis of standard deviation
  `hypot(noise_sigma_m, noise_bound_frac * row bound)`.
- **OA-AST-025** A compound item kept as raw bytes may have a primary subfield whose last octet sets no bit
  (real trackers write one in I062/390) and goes back as it came; a compound item with no subitem is still
  refused; in a compound item decoded into fields the trailing zero octet is refused, naming its byte.
- **OA-AST-026** An identification (I021/170, I048/240, I062/380 subitem 2) of six zero octets, which real
  radars send for "none", is kept raw and round-trips with the typed field empty; any other code outside the
  six-bit set is still refused.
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

## M3 — Surveillance tracking (oa-track)

### ADS-B-only tracker and its scoring (oa-track, oa-bench adapter)

- **OA-TRK-001** A measurement (time of applicability, sensor id, position with covariance, optional
  velocity with covariance, optional barometric or geometric altitude with quantisation, optional vertical
  rate, address and identity; one 72-byte record) is validated before use: a position out of range, a
  covariance that is not finite and positive definite, a bad velocity, an altitude or rate out of range, and
  a missing address are refused with a typed reason and counted; no track is made from them. Bad
  configurations (zero capacity, M above N, a non-positive time, an unknown filter mode) are refused.
- **OA-TRK-002** On straight flight with noise taken from NACp 9, the tracker's position error is below
  7 m RMS at 1 Hz (raw reports: 17 m) and its speed and heading errors are below 1 m/s and 0.2 degree; at
  17 s input the one-second output stays under 25 m. The horizontal state lives in a local east-north plane
  (`oa_geo::aeqd`, moved from `oa-truth` so both share it) re-centred on every update.
- **OA-TRK-003** Position noise is the NACp 95 % bound over 2.448 per axis; with those values the mean
  normalised innovation squared of a position is 2.0 (within 1.7 to 2.4), and a report that claims three
  times the true accuracy pushes it above 3.
- **OA-TRK-004** Constant-rate turns at 1.5, 3 (standard rate) and 6 degrees per second at 1 s input, and
  3 degrees per second at 5 s input, are followed (position under 15 m RMS, heading under 3 degrees, scored
  on the one-second output); the interacting pair beats a single straight-model filter with the same
  process noise by 34 to 99 % in position and by 4 to 50 % in speed, and beats the best of three single
  filters (process noise 0.05 to 5 m^2/s^3) by 0 to 99 % in position (the test prints the table).
- **OA-TRK-005** On straight flight the pair costs nothing against one straight filter, and the model
  probabilities follow the aircraft: the turn probability is above 0.8 in the middle of a turn and below
  0.1 on a straight leg, and the turn rate estimate is within 0.5 degree per second of a 3 degree per
  second turn.
- **OA-TRK-006** An aircraft accelerating at 1 m/s^2 is tracked to under 10 m RMS position and 2 m/s RMS
  speed.
- **OA-TRK-007** The vertical filter (level and climb/descent models, quantisation as noise of variance
  step squared over 12) tracks a profile of level, 2,000 fpm climb, level and 1,500 fpm descent with 25 ft
  quantised altitudes to under 12 ft RMS and 120 fpm RMS, and its model probabilities exceed 0.9 in the
  middle of each phase.
- **OA-TRK-008** A track 600 km from the origin at 64 degrees north is as accurate as one at the origin
  (position under 8 m RMS, speed under 1 m/s), because the frame is re-centred on every update and the
  state (velocity and the whole covariance) carried through the change of the frame's axes.
- **OA-TRK-009** A measurement that arrives out of order inside the window is applied by re-filtering from
  stored state (decided again in time order, OA-TRK-230): with every fifth neighbour pair swapped, each swap is re-filtered and replayed exactly
  once and the output after the last swap is bit-identical to the in-order run.
- **OA-TRK-010** A measurement older than the clock by more than the window, one inside the window but
  older than every stored state of its track, and an exact repeat (same time and sensor) are each counted
  and dropped under their own counter; one inside the stored states is applied.
- **OA-TRK-011** A track is confirmed by 2 reports within its confirmation window
  (`init_confirm_window_ns`), the second at least one expected interval after the first (the
  initiation delay is logged).
  - **The window.** By default, 3 expected intervals (3 s). The live regional profile uses 20 s
    (`ADSB_CONFIRM_WINDOW_NS`), readsb's own coverage-gap definition, so aircraft that report
    less often than every second still confirm.
  - **Restarts.** A lone report expires. A second report after the window restarts the track, and
    so does a second report implying more than 700 kt. Each case is counted.
- **OA-TRK-012** A silent track is flagged coasting from the first tick more than 3 expected intervals
  after its last update (104 s for a last update at 100 s) and dropped, logged and its slot freed at the
  first tick more than 60 s after it (no tick after 160 s).
- **OA-TRK-013** The fixed-rate output is a row per confirmed track at every whole second, one second
  apart; update rows carry the reports' own times.
- **OA-TRK-014** The same measurements give the same output bytes (the output digest and every column are
  equal across runs and across a different table capacity).
- **OA-TRK-015** Capacities are bounded and overflow is counted: reports of aircraft beyond the track
  capacity are refused and counted one by one, output rows past the table capacity are counted, and track
  log entries past the log capacity are counted.
- **OA-TRK-016** Two aircraft crossing 120 m apart keep their own addresses and each stays within 50 m
  of its own truth: identity is the address, never the kinematics.
- **OA-TRK-017** After the tracker is built, every tracker-owned vector keeps its capacity through a run with
  confirmations, late measurements, drops, restarts and overflow of the output, the log and the track
  table. The fixed-capacity diagnostic checks capacities only; it does not prove that no same-capacity
  reallocation occurred. The standalone counting-allocator gate is the allocation proof required by C5.
- **OA-TRK-018** The ADS-B adapter sets each report's own noise.
  - **Position.** Per axis, the NACp bound over 2.448. NACp 8 to 11 are checked against the
    DO-260B bounds.
  - **Velocity.** Computed from ground speed and track, with its covariance from NACv.
  - **Altitude.** Quantised to 25 ft.
  - **Unknown accuracy (live mode).** A report with NACp 0, no NACp in the carry age, or a source
    that is not ADS-B takes the NACp 5 bound, 926 m (`UNKNOWN_POSITION_EPU_M`). An unknown
    accuracy is never taken as better than the 14 CFR 91.227 minimum.
- **OA-TRK-019** NACp, NIC, SIL, version and NACv are carried forward at most 60 s.
  - **No quality in that age.** Quality mode removes the row, as truth's `no_quality_in_age`
    does. Live mode tracks it at the unknown accuracy.
  - **Velocity without NACv** is used and counted: as NACv 1 in quality mode, and at 10 m/s per
    axis in live mode (`UNKNOWN_VEL_SIGMA_MPS`, the loosest NACv bound).
  - **Geometric altitude only.** The row passes, flagged geometric.
- **OA-TRK-020** The adapter has two admit modes.
  - **Quality** (scoring and scope replay). Its gates are `oa_truth::quality_check`. On a mixed
    batch, its removals by reason (stale flag, source, no quality, NACp, NIC, SIL, version) equal
    `oa-truth`'s.
  - **Live** (the regional session's tracker). Every report with a valid position is tracked,
    whatever its source type or stale flag. A report that fails the 91.227 bar carries
    `M_LOW_QUALITY` (NACp under 8, NIC under 7, SIL under 3, version under 2, any of them unknown,
    or a source that is not ADS-B). Only an invalid position is removed.
- **OA-TRK-025** The scoring run's configuration comes from the measured interval distribution of set A:
  the expected interval is the median, the initiation interval the 90th percentile, the drop time truth's
  leg gap (120 s).
- **OA-TRK-027** The retained tracker resynchronization path emits exactly one current report-time row: it
  carries the resynchronization report time and address, uses the filter state initialized from that report,
  increments the resynchronization count once, and is not duplicated by a later tick. Current verification:
  `confirmed_in_order_resync_emits_only_its_current_report_row`
  (`crates/oa-track-core/src/tracker.rs:3097-3159`).

- **OA-TRK-040** Re-filtering keeps one anchor filter state and a ring of the last 12 measurements per track
  and rebuilds the state at a late measurement by applying the ring's measurements to the anchor; on three
  aircraft whose reports arrive scrambled by up to 14 positions, with wild positions and exact and
  different-sensor repeats, every output bit and every counter equals a reference that stores a full filter
  state in each ring slot and uses the same filter equations.
- **OA-TRK-041** A tracker filled to `MAX_TRACKS` aircraft with more reports each than the ring holds
  refuses the next aircraft under its own counter, re-filters a late report of a track in the full table,
  and reallocates no buffer.
- **OA-TRK-042** Tracker table memory is linear in track capacity. The full default table and
  rollback pool fit within 2,300 bytes per track plus the raw-altitude history from OA-TRK-355
  (32 bytes per track and 32 bytes per reserved snapshot). At 38,000 tracks without the fixed
  rollback pool, the table still uses less than 2,300 bytes per track.

### Radar fusion with registration (oa-track: radar, assoc, registration, fusion; study binary oa-track-fusion)

- **OA-TRK-030** A radar plot (slant range, azimuth, Mode C altitude) becomes a position in the track's local
  plane by the exact inverse of the WGS-84 east-north-up forward model the simulator uses (spherical start
  for the elevation, Newton on the target height), earth curvature and height included; the result inverts
  the forward model to within a millimetre and agrees with `oa-sensorsim`'s forward model.
- **OA-TRK-031** The plot covariance is first order in range, azimuth and height (along-range from range and
  height error, cross-range from azimuth times the ground range) with the range and altitude quantisation
  variance added, and matches a Monte Carlo of the conversion.
- **OA-TRK-032** Height comes from Mode C, else from the track the plot is tested against, else the plot is
  refused; Mode C altitude carries its quantisation noise.
- **OA-TRK-033** A registration bias is subtracted from the raw plot and its variance added to the plot's.
- **OA-TRK-034** An invalid site or plot (non-finite, out of range, zero period) is refused with a named
  error and never converted.
- **OA-TRK-035** The assignment of plots to tracks within a gate is solved exactly (components of the gate
  graph by union-find, a padded square problem per component, Hungarian method with potentials) and equals
  an exhaustive search on random instances; nearest neighbour is worse where two plots want one track;
  components above 160 fall back to greedy and are counted.
- **OA-TRK-036** A pair at or above the gate is never assigned; a plot whose assigned track has a competitor
  within the ambiguity margin is marked ambiguous.
- **OA-TRK-037** The per-radar range and azimuth bias estimate converges to the true bias with an uncertainty
  that is honest (the error is within 3 sigma over repeated runs).
- **OA-TRK-038** A residual beyond 4 sigma is rejected and the estimate is clamped to its limits.
- **OA-TRK-039** A reference with a larger position uncertainty moves the estimate less.
- **OA-TRK-048** Radar-only initiation needs 3 plots in 4 scans of one radar, consistent in position,
  speed, acceleration and altitude; one or two plots never make a track.
- **OA-TRK-049** Two isolated false plots never make a track.
- **OA-TRK-050** A Mode A code alone never assigns a plot, on any track.
- **OA-TRK-051** A plot carrying a Mode S address goes to the track keyed by that address (created if need
  be) and to no other, whatever the kinematics say.
- **OA-TRK-052** No decision reads the simulator's truth label: scrambling every label leaves the tracker's
  output byte-identical.
- **OA-TRK-053** Two tracks crossing at one altitude are held (the plot is not applied) while an assignment
  is ambiguous; identity is never swapped on kinematics alone.
- **OA-TRK-054** Registration learns a radar bias from ADS-B tracks of NACp 9 or better (at least 3 updates,
  newest at most 5 s old, predicted position sigma at most 15 m, altitude known, range at least 5 km),
  applies it to radar-only plots and publishes per-radar estimates over time. Invalid configuration and
  input are refused.
- **OA-TRK-055** Synthetic truth is exact by construction: a smooth analytic path (straight legs, turns,
  climbs) written as one-second knots, interpolated by `oa_truth::truth_at` within a centimetre of the
  analytic path.
- **OA-TRK-056** Synthetic paths are ordered and bounded (addresses, legs, times); invalid input is refused.
- **OA-TRK-285** A synthetic path is refused when its start or any knot position is not finite or lies more
  than 20,037,508 m (half the Earth's circumference) from the plane origin, or when an altitude or vertical
  rate is past 204,800 ft or 262,144 fpm; no truth is built from it.
- **OA-TRK-286** A row whose only altitude is geometric passes it flagged geometric whether the source flag
  or the geometric column carried it, so the tracker counts it as a skipped altitude either way.
- **OA-TRK-287** A radar site's scan epoch must lie in [0, 4e18] ns (1970 to about 2096); any other epoch
  is refused at configuration. A scan number is computed with checked arithmetic: a plot timed before
  the site's epoch is refused and counted with the plots refused by validation, never given a clamped
  scan number, so radar-only confirmation counts hits one rotation apart.
- **OA-TRK-289** The tracker configuration the fusion layer derives from a site passes the tracker's
  validation for every rotation period a site accepts (100 ms to 600 s, both ends included): the drop
  time is never below the clock-step limit it must exceed.
- **OA-TRK-290** Once the output table is full, an advance computes no further row: the rows it could not
  emit (the remaining ticks of each confirmed track, to the tick at which the track is dropped) are
  counted in the table's overflow count in one pass over the tracks, with no work per tick. One
  confirmed track, a one-row table, 100 ms ticks and an advance of one hour compute at most two rows
  (36,001 before) and count exactly the rows left out.
- **OA-TRK-291** The fusion layer's processing path (queues, ready inputs, per-radar association lists,
  events, initiation lists, candidates, track records, registration history, assignment log) runs in
  buffers made at start with named capacities and cleared and reused; a buffer at its capacity
  refuses and counts. Under three radars, registration, Mode S and radar-only plots over 384 s no
  such buffer changes address or capacity (a check on the buffers: it does not see a temporary
  allocated and freed within a call). The two per-key tables (hold runs, registration keys) are
  among the buffers checked.
- **OA-TRK-292** The fusion layer's per-key tables are fixed-capacity open-addressing hash tables
  made at start (linear probing, backward-shift deletion, a fixed hash with no seed): lookup,
  overwrite and removal agree with an ordered map; a new key into a full table is refused and
  counted and the table never grows; removal under collisions leaves every other entry findable;
  retention of a subset leaves exactly that subset. The order in which entries are evicted is the
  order the ordered maps gave.
- **OA-TRK-293** The tracker, fusion layer and their helpers call no platform maths function in
  production code (`sin`, `atan2`, `exp`, `ln`, `hypot`, `powi`, `mul_add` and the rest of a fixed
  list); the elementary functions are `oa-math`'s, so a run is the same bits on every IEEE-754
  machine (RULESET B6). The check is itself tested against a planted call.
- **OA-TRK-294** The model probabilities after an update equal the softmax of the log weights
  `ln(prior) - q/2 - ln(det)/2` to 1e-12 in every regime (large and small innovations, overflowing
  determinants, a singular model, an infinite form), the larger being exactly 1 before the floor;
  the stay probabilities of the Markov transition are `exp(-dt/tau)` for each dwell time.
- **OA-TRK-295** A filter's carried sine and cosine of its frame origin's latitude stay within 1e-13 of
  those of the origin it labels through thousands of updates, and the frame rebuilt from them
  projects as `frame_new`'s does.
- **OA-TRK-297** The fusion layer records where a bucket's work goes and what its work limits leave out:
  tracks predicted for association, coarse-window width, wide-list tracks and overflow, emitted coarse
  candidates and visits, exact gate work, polar build/query work and attempted query count, anonymous
  plots deferred when association work is incomplete, initiation tests and work, the separate bounded
  initiation-refusal pass visits, and candidates alive at most. Polar work shares
  `MAX_BUCKET_POLAR_WORK` across all radars in a bucket. `polar_index_query_work` per
  `polar_index_queries` is charged work per attempted lookup (including a capped lookup);
  `polar_index_build_work` per `polar_index_track_visits` is charged work per slot visit across the
  wide-track classification and posting-build passes, including sorting work in the numerator. These
  are work counters, not elapsed-time or latency measurements. Candidate visits and exact gates share
  `MAX_BUCKET_TESTS`; neither budget promises an equal per-radar share. Counters are diagnostics and
  are not read back by the layer.
- **OA-TRK-307** Proved (Kani, `fixed_map_agrees_with_a_reference_model_2_slots`): `FixedMap` agrees with a
  reference list through any sequence of insert, get, remove and retain: no key is lost or duplicated, `len`
  is the number of held keys, an insert is refused exactly when the key is new and the table is full, and
  nothing panics or indexes out of bounds.
- **OA-TRK-298** WITHDRAWN: proximity-based candidate merging and cancellation conflicts with E7.
  Replaced by OA-TRK-323 and OA-TRK-324; anonymous hypotheses stay separate and visibly unidentified.
- **OA-TRK-299** If a work or pair limit leaves any anonymous gate unfinished in one radar-bucket,
  every anonymous assignment from that radar-bucket is invalid: an omitted edge can connect apparent
  components or change a winner. Every anonymous plot is deferred from both update and initiation and
  the plots whose own gating was unfinished are counted by `anon_plots_ungated`, all plots deferred
  because the graph is incomplete are counted by `assoc_incomplete_deferred`, and the batch is counted
  by `assoc_incomplete_batches`. Hard-address assignments remain independent. The association loop starts
  at a plot that depends deterministically on the bucket and radar, spreading completed gate work around
  the scan. When gating completes, the result is independent of that starting point. A solver refusal on
  a complete graph likewise defers every anonymous plot and counts it in `assoc_refused_deferred`.
- **OA-TRK-300** The coarse association window is per track, so one uncertain track does not widen
  every query.
  - **Wide tracks.** A track whose window exceeds the standard search radius goes on a
    fixed-capacity wide list, which is tested against every anonymous plot. A track's window is the
    coarse margin plus eight standard deviations.
  - **Index.** The bounded polar index is queried at the standard radius. Width-band upper bounds
    and outward-padded radial cells select candidates, and the exact `coarse_passes` predicate
    filters them.
  - **Completeness.** The index results merged with the wide list must contain every eligible track
    that could pass its own window. This is a requirement on the implementation; the regression
    tests do not prove it for all inputs.
  - **Incomplete graphs are deferred whole** (OA-TRK-299) in either of these cases:
    - a track is left off a full wide list (`wide_full`);
    - an index build or query reaches `MAX_BUCKET_POLAR_WORK`. Partial results are then cleared.
  - **Over budget.** A candidate list over its gate-visit share is ranked by distance and track
    index, and only the nearest are gated (OA-TRK-222).
  - **No timing claim.** These budgets bound charged work. No latency or real-time claim is made.
- **OA-TRK-301** Initiation tests an anonymous plot against the anonymous candidates near it, found in a
  grid of the candidates by predicted position (cells and a wide list of fixed capacity for the candidates
  whose reach exceeds the standard one), and converts the plot once. The candidates tested for a plot are
  every candidate the all-candidates test could pass; a candidate that finds the wide list full is not
  tested in that bucket and is counted in `init_wide_full`; `init_tests` counts the exact tests and
  `init_visits` the candidates the grid returned.
- **OA-TRK-403** Radar initiation reserves enough shared bucket work to read and compact the
  largest candidate list a radar's plots could leave. A candidate that reaches confirmation can
  retire into the tracker when search uses all its remaining allowance. Other radars can use
  any credit left after actual retirement work is charged.
- **OA-TRK-302** A track's expected update interval is the shortest scan period among the radars that
  updated it within their last three periods (as of its newest update), and it is flagged coasting when
  its newest update is older than three of those intervals; a track no radar updated that recently keeps
  three of the configured expected interval (the longest scan period). The time to drop a track is
  unchanged.
- **OA-TRK-303** A candidate takes no hit later than its window: a candidate whose first hit is more than the
  initiation window of scans before a radar's plots of the bucket is expired before those plots are
  offered to it, whether or not the radar delivered plots in the buckets between.
- **OA-TRK-304** WITHDRAWN: fresh-track proximity does not prove ownership of a free plot.
  Replaced by OA-TRK-323; the plot remains available to its own candidate.
- **OA-TRK-305** WITHDRAWN: exactly one track per anonymous aircraft assumed proximity established
  identity. OA-TRK-323 retains source hypotheses; tracking quality reports their duplicates explicitly.
- **OA-TRK-306** The production association index is a fixed-capacity polar posting array: one posting per
  standard-width track, keyed by an upper-bounded 512 m window band and a 500 m slant-range cell, with
  unsupported or singular track terms in an ALWAYS class. A query seeks only the radial cells widened by
  a full cell at both ends, then applies `coarse_passes` (including its wrapped azimuth/cross-range test)
  to each visited posting. It returns ascending track indexes; the polar query uses budgeted heapsort or
  a stable two-pass radix ordering according to the candidate count. For every plot in the supported
  range/azimuth domain, the output is a superset of the tracks `coarse_passes` accepts, including
  width/range boundaries, wrapped azimuths, nadir and non-finite terms. This universal property is an
  implementation requirement, not a claim established by a finite test set. The fixed build/query work
  cap and incomplete-graph fallback are OA-TRK-300; this association index does not use geographic
  projection, latitude bands, or longitude seam cells.
- **OA-TRK-312** A track position that cannot be represented (not a number, past the projection's chart,
  or not within an `i32` of 1e-7 degree) is never a coordinate: a tick or update row for it is not emitted
  and is counted in `TrackerStats::rows_unrepresentable`, and a coordinate conversion in the tracker, the
  radar conversion and the scorer refuses such a value instead of saturating it to an integer (a row at
  0, 0 degrees).
- **OA-TRK-313** A plot at the antipode of a filter's frame, where the chart has no differential, is a
  counted position jump (`jump_rejected`), leaves the filter unchanged, and never puts NaN in a state; the
  tracker uses the `try_*` forms of the frame functions of `oa_geo::aeqd` and handles `None`.
- **OA-TRK-309** The allowance for a change of climb rate widens the gate and not the cost: a pair inside the
  gate only by the allowance costs `RESCUED_COST_FRACTION` of the total gate, so it is assigned only where no
  better pair wants either side, and the allowance stops growing at `GATE_MANEUVER_MAX_DT_S`.
- **OA-TRK-310** A plot placed under the vertical (its range under its altitude by less than the slack, so the
  point is over the antenna) converts to a position covariance the tracker accepts: where the covariance is a
  line (the determinant under `COV_LINE_RATIO` of the squared trace) its diagonal is raised by that fraction of
  the trace, so the plot is applied and not refused for a non-positive-definite covariance.
- **OA-TRK-323** Anonymous radar candidates retain their own source-local track hypotheses at confirmation.
  Proximity to another radar's track and equal, absent or conflicting Mode A codes never cancel a
  candidate, suppress its free plots or establish duplicate aircraft identity.
- **OA-TRK-324** `O_IDENTITY_UNCONFIRMED` (16) marks every row whose key is not a confirmed aircraft
  address.
  - **Radar-only keys.** Every emitted or predicted row keyed in the reserved radar-only
    namespace carries the flag. The key is a local handle and may describe the same aircraft as
    another hypothesis.
  - **Anonymous addresses.** Non-ICAO addresses (bit 24) also carry it. They are tracked under
    their own key, separate from any ICAO address with the same low 24 bits.
  - **Full ICAO addresses** do not carry the flag for being addresses.
- **OA-TRK-325** Initiation has a named work budget shared by all radars of a bucket. The remaining
  budget is divided among radars with plots, carrying unused credit forward. Candidate visits,
  address lookups, index construction/query, exact tests and retirement are charged before
  their work; exhaustion preserves unvisited candidates, explicitly refuses omitted plots and
  restores scratch buffers. Partial plot pairs never reach the assignment solver.
- **OA-TRK-326** Aircraft addresses offered to fusion or radar validation fit 24 bits plus the non-ICAO
  flag (at most `0x01ff_ffff`), or the radar's absent-address marker. An address outside that domain is
  refused and counted before it can enter a pending queue or claim a reserved local radar key.
  Local key exhaustion is refused without wrapping, issuing the absent marker or reusing a key.
- **OA-TRK-327** A standalone, isolated allocation check runs selected real tracker and fusion, conflict-alert cycle and shared-predictor probe, SUA probe, runway final-monitor and assigned-runway-verification entry points after initialization with an observing global allocator. Its three allocation API controls must be observed; each claimed route and normal, degraded or explicit-overload outcome has exercise evidence; and any observed allocation, counter overflow, failed control or missing route fails the check. Results name the exercised synthetic scope and do not imply coverage of every possible input or real-time crate.
- **OA-TRK-329** The coordinated-turn predictor computes the state mean from ten equally weighted
  spherical-radial points of the stored five-dimensional covariance. A second ten-point set
  applies the existing turn-discovery variance floor only to the predicted uncertainty: its
  second moment is centered on the first set's predicted mean, then existing process noise is
  added. The discovery regularization cannot shift that mean. The deterministic motion map and
  initial turn-rate prior are preserved. Fixed-size square-root factorization accepts positive
  semidefinite covariance, including exact zero directions, and refuses non-finite, asymmetric
  or indefinite inputs without jitter or a fallback model.
- **OA-TRK-330** A failed horizontal numerical prediction refuses the measurement, preserves
  the prior filter state and increments a named numerical-refusal counter. Unavailable predicted
  output is explicit and counted when an output row is withheld; a numerical refusal prevents
  a capacity or synthetic-accuracy pass.
- **OA-TRK-331** Numerical refusal while advancing a history anchor or replaying a late update
  leaves the per-track state, history, category and output unchanged. The incoming update is
  counted once as numerically refused; no partial replay or uncounted history loss is committed.
- **OA-TRK-332** Read-only forecasts distinguish an absent track from numerical or coordinate
  failure. Fusion counts failed eligible forecasts as loss, including association and registration
  queries; an ineligible tentative hard-address track is classified before forecasting. A failed
  forecast never establishes that an existing key has disappeared.
- **OA-TRK-333** Starting with `output_new` and using the output append/clear operations,
  every stored row fills all fifteen columns, preserves prior rows bit for bit (including
  floating-point payloads), and keeps their lengths equal and within the configured capacity.
  A full buffer preserves every column and saturating-increments its overflow counter.
  Clearing empties every column while preserving the configured capacity, accumulated overflow
  and each column's reserved capacity.
- **OA-TRK-334** For a per-track report decision whose resulting track is confirmed, an applied,
  begun or resynced report makes exactly one non-tick row attempt at that report's time and full
  track address. Each attempt is accounted as a stored row, an explicitly unrepresentable row,
  or output-capacity overflow. A rejected or unconfirmed report makes no report-row attempt.
  During late replay only the newly inserted report may produce a report-time row; later
  replayed history entries do not create backfilled report rows. Tick output is accounted
  separately. Public lookup, clock admission and held-release behavior retain their own checks.
- **OA-TRK-335** A numerical refusal inside a per-track update or late replay restores every
  saved track-transaction field, history entry, prior output column and overflow value, including
  refusal after a partial replay emitted output. The saved statistics are restored except for
  one saturating numerical-refusal increment. Event admission and any clock/tick work preceding
  that transaction remain recorded. No partially replayed state or row is committed.
- **OA-TRK-336** At the production sensor-table capacity, live-sensor counting stays within the
  table bound and cannot increase when only the clock advances with the same nonnegative drop
  interval. Updating an existing sensor preserves its maximum accepted timestamp; inserting a
  new sensor into a full table replaces the first least-recent slot and saturating-increments
  eviction exactly once, preserving every other entry.
  - Proved with Kani, at the production capacity: the count cannot increase when only the clock advances
    (`full-sensor-monotonicity`), and the update and insert behaviour (`full-sensor-note-existing`,
    `full-sensor-note-new`). Each proof states its fixture, timestamp domain and capacity; none implies
    that the whole clock policy is correct.
  - Tested, not proved: the count equals the number of sensors inside the drop interval, against an i128
    reference, on 20,000 random full tables with clocks over all of `i64`, `i64::MIN` and `i64::MAX`
    stored, and drops up to one day.
- **OA-TRK-318** The coarse query lists each track at most once as it appends, so its output never
  holds more entries than the index has tracks and a buffer sized for the tracks is never grown, whatever
  the pieces of the rectangle share (tracks on the boundary of two pieces included); the tracks listed
  are the same as when the output was sorted and deduplicated afterwards.
- **OA-TRK-066** An output row without an altitude has NaN in the altitude, altitude variance and vertical
  rate columns (not 0 ft) and the flag clear; the scorer takes the altitude through
  `scored_altitude_ft`, which gives the absent value for a clear flag or a non-finite column; the
  output digest hashes absent columns as zero, so it equals the earlier digest of the same run.
- **OA-TRK-067** The tracker's plausibility check on the second report of a tentative track is the speed
  rule `oa_adsb::jump_verdict` (category, ground speeds, hard cap), not a fixed 700 kt: a 950 kt
  aircraft reporting 950 kt is not restarted, a 300 kt one that moves as far is, and one report
  printing a fast category does not excuse a 2,782 kt displacement. The category is the track's
  trusted one under `oa_adsb::category_observe`. The output digest of the ZAU clip is unchanged.
- **OA-TRK-068** A measurement more than the step limit (10 s, the out-of-order window, a configured
  value) ahead of the tracker clock does not move the clock or touch any track until a run of three in a
  row, none earlier than the one before by more than the window, confirms it (the others are counted as
  held and applied after the step; see OA-TRK-191, OA-TRK-192, OA-TRK-199); a confirmed step, and `tracker_advance` over a long gap, emit ticks
  only while a track could still be live and jump the tick grid over the rest in one sweep, counting the
  skipped ticks. `tracker_advance` is not subject to the limit (its caller, the replay clock, has its own
  confirmed rules).
- **OA-TRK-069** A time of applicability or an advance beyond about 146 years either side of the epoch
  is refused and counted under its own reason, and a tick must be between 100 ms and a quarter of the
  range, so rounding to a tick and stepping from tick to tick cannot overflow or stop advancing.
- **OA-TRK-070** The assignment solver refuses a gate that is not a finite positive number, with a typed
  error and every plot left unassigned (a NaN or infinite penalty makes the padded problem meaningless);
  the same solver then works on a valid gate.
- **OA-TRK-071** The assignment (union-find, component grouping, Hungarian method, greedy fallback, the
  pair lookup and the ambiguity pass) runs in buffers allocated at start: their addresses and capacities
  are the same after solves of every shape, and an input with more tracks, plots or pairs than the buffers
  hold is refused with a typed error (counted by the fusion layer), never grown into. Fusion's own
  association buffers are likewise unchanged across a run with holds and forced resolutions.
- **OA-TRK-072** A plot with a Mode S address is applied to the track of that address only inside a wide
  gate (chi-square, 3 degrees of freedom, tail about 8e-11); a gross mismatch is counted and not applied. A
  track takes at most one plot per radar and bucket: of several Mode S plots the nearest, and no anonymous
  plot once a Mode S plot has taken the track.
- **OA-TRK-073** A flooded bucket costs a bounded amount: plots of one radar beyond 16,384 in a bucket,
  pairs beyond the pair limit and exact gate tests beyond the test limit are counted and not processed;
  the ambiguity and pair-lookup passes are one pass over the pairs, so 20,000 plots over 20,000 tracks are
  associated in under 3 s in a debug build (the quadratic scans took over 3 s of that alone and grow with
  the square), and a call that finds no input ready does not scan the queue.
- **OA-TRK-074** Radar registration uses a reference aircraft only after it has made several residuals and
  at least four distinct references are current, and only when its mean residual agrees with the median of
  the others'; a few references that misreport their position (two of twelve, 250 m) do not move the
  estimate, which stays within 10 m and 0.015 degree of the truth, and two references alone teach nothing.
  Through the fusion layer, two of eight ADS-B aircraft displaced 200 m leave the estimate within 20 m.
- **OA-TRK-075** A step change of a radar's bias (a realignment, 50 m and 0.05 degree to 200 m and 0.2
  degree) is followed within a few scans of the references: a CUSUM over the residuals that passed the
  agreement test restarts the estimate at their mean, counted and published with each estimate; an honest
  steady radar over 9,600 residuals is never restarted.
- **OA-TRK-076** Two aircraft flying together 90 m apart, every plot of which is ambiguous, are not starved:
  a track whose last two plots were held takes the next on the assignment's evidence (counted), where the
  plain hold applied none of the 74; both tracks are confirmed and no third track is made.
- **OA-TRK-077** A report is a duplicate when any report in the track's ring has its time and sensor, not
  only the newest or the one just before it: a repeat of one sensor's report after another sensor's report
  at the same instant is counted and not applied again, in order and out of order.
- **OA-TRK-078** A late report applied by re-filtering keeps the track's run of rejected reports when the
  replay itself had no rejection, restart or resync (OA-TRK-231), so the rejection that would have
  re-initialised the filter still does.
- **OA-TRK-079** A spill refuses a directory that exists and has anything in it, creates its column files
  new, and on drop removes only those files (by name) and then the directory if it is empty; a file put
  into the directory meanwhile survives.
- **OA-TRK-280** A spill that fails partway through creating its column files removes only the files that call
  created, and the directory only if that call created it: files another writer made in the same directory
  survive.
- **OA-TRK-080** Reading a spilled run checks every column file's size against the row count and refuses a
  truncated or extended column of any of the 15, with a typed error naming the column and the bytes found
  and expected.
- **OA-TRK-081** A plot in the overhead cone (within about three degrees of the vertical, where the
  height barely depends on the elevation) is converted, by bisection on the elevation, to within 5 mm of
  the point it was made from; a plot whose altitude is higher than its range reaches by up to 500 m (the
  range error of a radar) converts to the point under the vertical, and only a larger discrepancy is
  refused, with its own error.
- **OA-TRK-082** Time passes for the tracks when every sensor is quiet: advancing the fusion layer to a
  time with nothing pending still runs the tracker to the end of the last completed bucket, so a track
  with no reports gets its fixed-rate rows, is marked coasting and is dropped at the drop time.
- **OA-TRK-083** The antipode of a frame's origin is not projected onto the origin: it is placed half the
  sphere's circumference away, so a report of a position on the far side of the earth is a jump the
  tracker refuses, not a coherent update.
- **OA-TRK-084** The fusion layer's bookkeeping does not grow with the run: the per-address registration
  table is cut back to the tracks the tracker holds whenever it reaches the tracker's capacity (an
  address the tracker refused is not recorded), and the radar-only track records stop at a limit, counted,
  and can be drained by the caller.
- **OA-TRK-085** Every live track up to the configured capacity takes part in association: the
  association's limit is not below the tracker's capacity, and a tracker configured for more than the
  limit is refused when the fusion layer is made.
- **OA-TRK-086** The digest of a spilled run equals the digest of the same rows in memory when rows have
  no altitude: the altitude columns of such a row hash as zero in both.
- **OA-TRK-087** A report the tracker did not take (a repeat, or one refused for its covariance) does not
  count toward a track's eligibility as a registration reference.
- **OA-TRK-088** A bucket already processed is not processed again: inputs for it that arrive after the
  advance past it are counted late and dropped, so batching the calls does not change what is
  associated. An advance closes every bucket before its time, whether or not the bucket held an
  input.
- **OA-TRK-150** A report of a track whose newest report gives no ground speed (no category, a radar-only
  track) is judged against the filter's own estimated ground speed once the track has two updates, not
  against the 2,000 kt ceiling of "no category": a track steadily flying 300 kt is restarted by a report
  displaced as a 1,500 kt move, a 900 kt track is not restarted by its own next report, and a track with
  one update (no estimate yet) is judged as before.
- **OA-TRK-151** The matrix solve of the assignment breaks an exact cost tie by the lowest track index: two
  tracks equally good for one plot give it to the lower, whatever the order of the pairs.
- **OA-TRK-172** A radar plot whose time is outside the tracker's own limit on a time of
  applicability (about 146 years either side of the epoch) is refused by validation and counted with the
  other refused plots; plots at the smallest and largest times and one past the limit either way are
  refused, and no time difference taken of a plot's time can overflow.
- **OA-TRK-173** The tracker keeps the newest update time any track has had and uses it, not a scan of
  every slot, to jump over the ticks that no track could still use: the rows of a run with drops and gaps
  of hours are those the full scan gave, bit for bit, and the kept time is never older than any live
  track's.
- **OA-TRK-174** A radar's registration estimator has a configured number of reference slots (256 by
  default, allocated at start). A reference keeps its slot while its aircraft makes residuals and gives it
  up only after six scans without one; an aircraft that finds every slot held is ignored and counted. With
  300 aircraft eligible in every scan registration starts within a few scans and the estimate is as good as
  with twelve.
- **OA-TRK-175** The run of plots held for ambiguity is kept per track and radar, so each of several
  overlapping radars holds its own plots before one is applied on the assignment's evidence; a full table
  drops the entry touched longest ago (the lowest key among those) and counts it.
- **OA-TRK-176** A track is marked (a flag on its output rows) while a Mode S plot of its address has
  fallen outside the wide gate of its position within the last three scans of a radar, and the mark is
  counted; the position, the filter and the assignment are not changed. An ADS-B track 5 km from where two
  radars see its Mode S plots carries the flag, an honest one does not, and the flag clears after three
  scans without a contradiction.
- **OA-TRK-177** Association uses the polar posting index and per-track wide list specified in
  OA-TRK-300 and OA-TRK-306. Each returned candidate is checked with `coarse_passes` before exact gating.
  Candidate visits and exact gates are charged to the bucket-shared `MAX_BUCKET_TESTS`; polar index
  construction and queries are charged to the bucket-shared `MAX_BUCKET_POLAR_WORK`. No equal per-radar
  work share is promised. A cap that leaves an anonymous candidate graph incomplete is counted and defers
  that radar-bucket's anonymous plots as specified by OA-TRK-299. Universal candidate-superset correctness
  is required by OA-TRK-300/306; finite tests and observed run times are evidence for selected cases, not
  proof of that invariant or a strict real-time latency qualification.
- **OA-TRK-190** The step limit is a configuration value (`clock_step_limit_ns`, default the
  out-of-order window); a configuration with a limit below the window or not below the drop age is
  refused.
- **OA-TRK-191** No single measurement moves the tracker clock by more than the step limit once tracks are
  live: one measurement 299 s ahead is held, the clock does not move and no track is swept; repeated
  measurements 299 s, 598 s and so on ahead from one address and one sensor never move it, and the real
  measurements that follow are all applied.
- **OA-TRK-192** A measurement more than the limit ahead is held unless it completes a run of three
  consecutive far-ahead measurements (each no earlier than the one before by more than the window) from at
  least min(2, live sensors) distinct sensors and min(3, live tracks) distinct addresses, the run kept in a
  bounded buffer of the last 8; with no live track, or with every live track its own address and every
  live sensor its own sensor, it steps at once (nothing else is at stake). A run from one sensor does not
  step while two are live and steps when a second joins; a whole-feed pause of 30 s steps after three
  measurements and the tracks continue; one aircraft from one sensor after a 15 s gap steps at once.
  A live sensor is one with a measurement accepted within the drop age of the clock, kept in a table of 64
  (a full table reuses the least recently accepted place and counts it).
- **OA-TRK-193** Proved (Kani, `gate_decide_is_total`): the clock gate is total and free of overflow and
  out-of-bounds access for every time (the clock `i64::MIN` included), address, sensor and track count.
- **OA-TRK-194** Proved (Kani, `gate_step_forward_needs_a_confirmed_run`): with live tracks, a far-ahead
  measurement steps at once when only its own track and sensor are live, and otherwise only as the third of
  three consecutive ones from the distinct sensors and addresses of OA-TRK-192.
- **OA-TRK-195** Proved (Kani, `gate_step_back_needs_span_count_and_spread`): a step back needs at least six
  late refusals with no accepted measurement between, spanning at least the out-of-order window of their
  own times, from at least min(2, live sensors) sensors and min(3, live tracks) addresses, and moves the
  clock to the newest of them; a sensor counts as live for this only if its newest accepted time is no
  later than the run's newest time plus the window (a sensor live only because of data ahead of the real
  time must not raise the bar for the real ones).
- **OA-TRK-196** A tracker clock moved ahead of real time (a confirmed step from colluding sensors) comes
  back: after a run of late refusals as in OA-TRK-195 the clock takes the newest late time, the tick grid
  restarts after it, every track updated after the new clock is dropped and counted
  (`time_future_dropped`), the step is counted (`time_steps_back`), the measurement that completed the run
  is applied at the new clock, real tracks are rebuilt and output continues. Output rows after a step back
  carry earlier times than rows before it.
- **OA-TRK-197** A stale batch from one slow sensor while another delivers in-window data never steps the
  clock back (an accepted measurement ends the run of late refusals).
- **OA-TRK-198** Proved (Kani, `gate_accept_is_within_window_and_limit`): an accepted measurement is never
  more than the step limit ahead of the clock nor older than the out-of-order window.
- **OA-TRK-199** Confirmation delays measurements, it does not lose them: the far-ahead measurements of a
  run (the last 8, kept in a buffer allocated at construction) are applied in arrival order at the new
  clock, before the measurement that completed the run, each through the track's own ordering (in order,
  duplicate, late), and counted (`time_held_applied`); a run that is refuted (an accepted measurement, a
  step back, or a break in the run) discards its held measurements, which stay counted in `time_held`. One
  aircraft from one sensor at 17 s intervals has every report applied and none held; two aircraft reporting
  together 17 s apart on one sensor lose no report.
- **OA-TRK-200** Sensors live only because of data ahead of the real time (a forged clock's) do not lock a
  real sensor out of the step back: two colluding sensors that put the clock ahead, then one real sensor
  with many aircraft, step it back after the run.

- **OA-TRK-230** A report applied late (older than its track's newest update, inside the window) is decided
  again with the stored reports after it, in time order, through the decision an in-order report gets
  (initiation window, plausibility, position gate, rejection streak, resync): the track's hits,
  confirmation, restarts, filter state and stored history equal those of the same reports arriving in time
  order. A far, huge-covariance late report cannot confirm a tentative track that in-order arrival restarts.
- **OA-TRK-231** The rejections, rejection streak and resync that the replay of a late report produces are
  kept (a streak of 3 and a resync at the fifth rejection equal those of in-order arrival); the live streak
  is put back only when the replay had no rejection, restart or resync (OA-TRK-078).
- **OA-TRK-232** The tracker's velocity limit is the supported speed envelope of `oa-adsb`
  (`SPEED_ENVELOPE_KT`, the highest category cap, 4,088 kt): one definition, no limit of the tracker's own.
- **OA-TRK-233** A velocity up to the envelope is accepted (2,916 and 3,000 kt with and without velocity pass
  alike); one above it is refused as a bad velocity and counted, and no track is made from it.
- **OA-TRK-234** Exact repeats (same time, address and sensor) of a far-ahead or a late measurement do not add
  members to a run, in the gate or in the held buffer: three repeats of one far-ahead report do not step the
  clock, with other tracks live or with one track live that another sensor delivers.
- **OA-TRK-235** When only the measurement's own track and sensor are live, the first far-ahead report steps
  the clock at once and its exact repeats add nothing (counted as duplicates, none applied or held).

- **OA-TRK-210** A radar plot's position covariance is in the target's own east-north frame: the range,
  azimuth and height errors are linearised exactly (the elevation adjusting to hold the height) and rotated
  into the target's local frame, so the ellipse is oriented along the true range axis at any latitude and
  bearing, and matches a central finite-difference Jacobian of the conversion to 1e-6 of its trace at sites
  from the equator to 85 degrees and targets 50 to 600 km away.
- **OA-TRK-211** At 80 N and 500 km east, where the meridians have converged by 24 degrees, an elongated
  plot covariance accepts a residual along the range axis and rejects the same residual across it.
- **OA-TRK-220** The polar coarse index works in the radar's slant-range and wrapped-azimuth terms, so
  geographic poles and the antimeridian do not create coordinate cells or discontinuities. A track
  with singular or unsupported polar terms is in the always-included posting.
- **OA-TRK-221** At nadir and near nadir, including ground range below 1 m, every track the exact
  coarse predicate accepts is retained by a completed polar query. If its work cap prevents completion,
  the query clears partial output and the incomplete anonymous graph is deferred under OA-TRK-299.
- **OA-TRK-222** When the visit budget is shorter than the candidates, the nearest by coarse distance
  (then lowest track number) are tested, not the lowest numbered; the plot is marked capped and the
  incomplete radar-bucket is deferred under OA-TRK-299 rather than applied from a partial graph.
- **OA-TRK-253** Interval statistics of measurements at the extremes of the clock, and the fusion tracker
  configuration for a radar period at the largest value, saturate and do not overflow.
- **OA-TRK-260** A plot's position covariance, given in the target's own east-north axes, is mapped into
  the filter's plane as `J R J^T` (J the differential of the projection at the plot) before the gate and
  the update: at 89.99 degrees, 0 to 90 degrees east, the normalised innovation equals the one computed
  with an independent finite-difference J, and at 45 degrees likewise.
- **OA-TRK-261** A known anisotropic physical ellipse, position and velocity, is the same physical
  ellipse and velocity in east and north after the frame is re-centred, 1.6 km away near either pole and
  at midlatitude (within 0.3 %).
- **OA-TRK-262** A change of frame carries every model's position mean, velocity mean and the whole
  state covariance (position and velocity blocks and their cross terms) by the differential of the
  change of frame; a quarter turn exchanges the east and north blocks and cross terms.
- **OA-TRK-263** A track's output position and velocity covariances are in east and north at the output
  point: a track started from a plot returns its covariance and velocity at the start, at 45 and 89.9999
  degrees and in the south, to 1e-4.
- **OA-TRK-264** No order or selection in the tracker reads the sign or payload of a NaN: the greedy order of
  a component larger than `MAX_COMPONENT` uses `oa_math::cmp_canon_f64`, so positive, negative and payload
  NaN costs have one canonical order. When a plot has more coarse candidates than its visit allowance,
  `coarse_distance` maps NaN geometry to zero; the bounded ranking packs the nonnegative distance bits in
  the high portion and the track index in the low portion, then orders the integer keys. Thus all NaN
  geometries produce the same selection and ties use track number. Real-data digests are unchanged where
  no NaN reaches a migrated sort; a sort that does see NaN uses the canonical ordering rather than the NaN
  sign (OA-TRC-260 keeps raw float-order and sign methods out of non-test workspace sources).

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
- **OA-TRK-342** The tracker can re-anchor on a run of rejected reports that agree with each other
  (`resync_consistent_k`, 0 = off, else 2 to 5): after that many consecutive rejected reports,
  each plausible after the previous rejected one by the speed rule (`oa_adsb::jump_verdict`), and
  the last also plausible after the track's last applied position, the filter restarts at the
  last (counted as a resync). A run of forged reports that the aircraft could not have flown to
  since its last applied report never re-anchors the track.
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
- **OA-TRK-348** The track's next applied report decides an unconfirmed move.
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
    - It also proves `update_in_order_held` for a report that is not applied (OA-TRK-354).
    - Integration tests check that an applied report of the real filter decides as stated.
- **OA-TRK-349** A rollback restores the snapshot, then applies the report.
  - **Restored:** filters, measurement history, times, counts, category and state. If the report
    is then not applied, the rollback is undone and the move stays.
  - **Kept:** the fusion columns (`disagree_until_ns`, `expected_ns`), the tracker's counters and
    its newest-update bound.
  - **Late re-filter during a move.** The rollback point is derived again from the ring: the track
    as it was before the move's report. If that report is no longer in the ring, the snapshot is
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
- **OA-TRK-354** A report that is not applied changes nothing but its counters (Kani).
  - **What stays.** The track, its move columns and its snapshot are unchanged, with these
    exceptions:
    - the current filter's run of refusals;
    - `jump_rejected`, which rises by one;
    - at most one of `moves_decision_rejected` and `moves_old_path_votes`, which rises by one.
  - **Nothing else.** No row is emitted and no outcome is recorded.
  - **Snapshot.** The snapshot taken from the update's own transaction capture equals the track's
    state in every field. One unit test (with a wrapped ring) and four Kani proofs check this.
  - **Scope of the proofs.** Nine harnesses, each with one group of columns symbolic, `decide` and
    `filter_apply` stubbed to the real rejected path, ring loops bounded by `RING_DEPTH` (12), and
    the default configuration. The harness comments in `oa-track-core/src/tracker/proofs.rs` list
    the symbolic fields.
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

## NAM ACC-to-ACC interface (oa-nam)
- **OA-NAM-001** The crate models exactly the 25 messages of the NAM Common Coordination ICD
  (NAS-IC-21009205 Rev G, Part II Table 2): FPL CHG EST CNL CPL MOD ABI MIS IRQ IRS TRQ TRS ASM RTI
  RTU RLA RTA POI PLA POA POJ TOC AOC LAM LRM; any other mnemonic is refused with Table A-1 code 60.
- **OA-NAM-002** Whatever `parse` accepts, `encode` reproduces byte for byte, and whatever `encode`
  produces parses back to the same value; where the ICD allows more than one spelling the model
  keeps which one was used. Arbitrary bytes never panic any parser.
- **OA-NAM-003** Every example message printed in Part II (sections 3.1.1 to 3.8.2) parses, encodes
  to its canonical text, and frames and unframes, each with its section and page as the citation.
- **OA-NAM-004** The tolerant parser accepts the typography of the printed examples (en dashes,
  a space beside a hyphen), counts the spaces it dropped, and refuses an example with a real
  defect (POA 3.7.3.3); the strict parser refuses any space beside a hyphen.
- **OA-NAM-005** An input that breaks a field rule is refused, never repaired, with an error that
  names the reason, the field, the offset and the Table A-1 LRM code a receiver would send.
- **OA-NAM-006** A message is 17 to 1800 bytes of printable ASCII between one pair of parentheses;
  shorter, longer, non-ASCII, or with parentheses inside is refused, and no input panics.
- **OA-NAM-007** The transport frame is a four-digit uppercase hexadecimal length followed by the
  message; partial input waits, lowercase or non-hex digits and lengths outside 17 to 1800 are
  refused, and the frame length must match the message.
- **OA-NAM-008** Field 22 amendments are accepted with or without a leading zero in the indicator,
  keep the spelling used, and obey the per-message rules (CHG and MOD change 07(a) alone; ABI
  carries fields 9 and 15).
- **OA-NAM-009** The Field 18 of an LRM is `RMK/` followed by an error code, a field number and
  text separated by oblique strokes; the LRM code tables of Table A-1 and Attachments 2 and 3 are
  data.
- **OA-NAM-010** In INACTIVE, an Activate request sends an IRQ and goes to ACTIVATING; every
  other event is ignored, and a request to send is refused (NAS-IC-82422100 Figure 3-3).
- **OA-NAM-011** In ACTIVATING, an IRS answering one of our IRQs goes to ACTIVE; an IRS timeout
  resends the IRQ; the optional retry limit sends a TRQ and goes to INACTIVE; a received IRQ is
  answered with an IRQ and an IRS; a received TRQ is answered with a TRS; a Deactivate request
  sends a TRQ and goes to INACTIVE; anything else is ignored (3.2.2.4.1.2).
- **OA-NAM-012** In ACTIVE, silence for the idle time sends an ASM; a LAM clears it; no LAM in time
  sends an IRQ and goes to ACTIVATING; a received ASM is answered with a LAM and a received IRQ
  with an IRS; a received TRQ is answered with a TRS and the session re-activates; a Deactivate
  request sends a TRQ and goes to DEACTIVATING (3.2.2.4.1.3).
- **OA-NAM-013** In DEACTIVATING, a TRS or a TRQ or the TRS timeout goes to INACTIVE; responses are
  still processed and sent; pending messages are abandoned and counted when the session ends
  (3.2.2.4.1.4).
- **OA-NAM-014** Message numbers run 000 to 999 and wrap; a received message from or to the wrong
  unit is discarded; received numbers are classified first, in order, duplicate or gap. Entering
  INACTIVE clears the inbound sequence baseline so the next tracked number is classified first.
- **OA-NAM-015** An answered-message table of at most 128 entries matches each LAM, RLA, PLA or LRM
  to the message it answers by kind and number, reports an overdue one (resending first when
  configured), and refuses a new message, numbering nothing, when full. A response-expected send
  whose next number remains pending is refused and counted without advancing the sequence.
- **OA-NAM-016** The session step is a pure function of configuration, state, event and time; it
  returns at most 8 actions, never reads a clock, and reports the next timer deadline.
- **OA-NAM-017** Every LRM code the codec can produce is in the code table, in increasing order,
  with the ICD's field and text.
- **OA-NAM-018** The ICD workload figures (Table 29 per-flight counts, Table 3-IV peak rates, the
  13.2 RTUs per handoff arithmetic, the latency and size bounds) are carried as data and agree
  with each other and with the codec's size limits.

## NAM ACC-to-ACC interface, review corrections (oa-nam)
- **OA-NAM-019** A CHG carries 13(b) and Field 18 (Table 4), except that a change of the ACID
  alone, a Field 22 holding the single amendment `07/`, may omit both (3.1.2.3, the ICD's own
  example); a CHG that changes anything else without them is refused with the missing field.
- **OA-NAM-020** Field 10 is checked for syntax: 10(a) designators valid and not repeated (codes
  71, 73), `N` alone and not `S` with `V`, `O` or `L` (75); 10(b) valid, not repeated, one Mode S
  letter at most, ADS-B `B1 B2 U1 U2 V1 V2` and ADS-C `D1 G1` (65, 66, 72, 74, 76); and, where the
  message carries Field 18, `N` with COM/, NAV/ or DAT/ (64), PBN/ without `R` (86), `R` without
  PBN/, `Z` without COM/, NAV/ or DAT/, `G` without NAV/ (91); more than eight PBN values is 84.
  Checks that need flight-plan state are not made and are listed in the README.
- **OA-NAM-021** Validation runs under a profile, `Core` (Part II) or `EramAttachment2` (the
  default); block altitudes in 14(c), unknown speed and heading in Field 32, and the RTA contact
  data in 31(c) (28 characters, `frequency/name/function`) are accepted only under
  `EramAttachment2`, and Field 31(c) of every other message is 20 alphanumeric characters.
  Supersedes the single 28-character text rule of OA-NAM-003 for those messages.
- **OA-NAM-022** An IRQ received in INACTIVE is reported to the application and nothing is sent
  (Rev G B.1.6); with `inactive_ignores_irq` it is ignored as in the IRD Figure 3-3. Supersedes
  "every other event is ignored" of OA-NAM-010.
- **OA-NAM-023** Messages awaiting a response stay pending across ACTIVE to ACTIVATING, are timed
  out while ACTIVATING, and a late response still matches; they are abandoned only when the
  session goes INACTIVE. Supersedes the abandonment on re-activation implied by OA-NAM-012.
- **OA-NAM-024** A message whose sender or receiver in 03(b) is not the partner or us is counted
  and answered with an LRM action (code 1 or 2, field 3), never dropped silently, except an LRM,
  which is counted and not answered, and in INACTIVE, where it is ignored and counted.
  Supersedes "discarded" in OA-NAM-014.
- **OA-NAM-025** An LRM that answers no message of ours still pending, or answers our ASM, is
  delivered to the application with its reference; other unmatched responses are discarded.
- **OA-NAM-026** A response whose 03(c) names other units is discarded as a foreign reference;
  the received-number sequence counts only messages the session processes; an ASM's LAM is still
  processed in DEACTIVATING.
- **OA-NAM-027** The retry number of a repeated IRQ follows the profile: the same number under
  `Core` (Rev G B.1.6), a new number under `EramAttachment2` (Attachment 2 2.10).
- **OA-NAM-028** The LRM code and field follow the profile: a missing time in 13 or 16 is code 21
  and in 14 is 24; under `EramAttachment2` a bad message number and a bad 03(c) in RTI, RTA, RLA
  and RTU are 57, and codes 17 and 63 to 66 take the field of Attachment 2 Table 2-2.
- **OA-NAM-029** The amendments of an ABI Field 22 may come in any order, each of 8, 9, 10, 15, 18
  at most once. Supersedes the ascending-order rule of the first version.
- **OA-NAM-030** A POA with the SSR of Rev F in 07 parses and encodes back to itself; a POJ with
  one is refused.
- **OA-NAM-031** `Profile::RevE` validates Part II of Rev E (15 April 2016): the ASM carries 03(c),
  the POI does not, the POA carries 07 a, b, c, the POJ is a Field 18 reason, metric altitude is
  allowed in Field 32(e), none of the Attachment 2 additions apply, and a POA or POJ expects no
  response. All other messages and fields are as under `Core`.
- **OA-NAM-032** A message kind with no definition in the schema is an error (`Mnemonic`, code 60),
  never another message's definition: `spec` and `spec_for` return `None`, and `parse_header`,
  `fmt_header` and `encode` refuse.
- **OA-NAM-033** Message-number arithmetic in the session is reduced modulo 1000 before it is
  used, so no `u16` value in `next_number`, `rx_last_number` or a header number can overflow it.
- **OA-NAM-034** The session counts every discard and every refused send under its reason
  (saturating, `discard_count` and `refusal_count`), in addition to returning it as an action.
- **OA-NAM-035** After `new_session`, `session::step` allocates nothing through activation,
  message traffic, retries, a full pending table and deactivation (the `nam_session` route of
  `validation/oa-alloc-check`).

- **OA-NAM-036** Item 15 preserves and validates the ICAO speed/level header, DCT and ATS
  designators, significant-point forms, speed/level changes, IFR/VFR transitions, and cruise
  climbs in FPL and CHG. Missing or malformed groups return a Field 15 refusal. Parsing preserves
  filed point spellings and does not guess coordinates or resolve duplicate names; route
  expansion and semantic refusal remain the responsibility of a caller using the current
  NASR/CIFP model.
- **OA-NAM-037** The field codec parses and round-trips the ICAO Appendix 3 DLA message fields
  3, 7, 13, 16 and 18. A DLA updates departure time and does not create, replace or amend Item 15.
- **OA-NAM-038** Given syntactically parsed ICAO Item 15 route elements and the current NASR/CIFP
  model, resolve named, coordinate and bearing-distance points only to exact model identities;
  preserve full point identity while expanding ATS routes and coded SID/STAR paths; enforce
  available airway MEA values; require explicit source-backed magnetic variation for
  bearing-distance points; and return stable Field 15 refusals for missing, ambiguous,
  disconnected, unsupported, invalid-source or over-capacity cases without inventing a point or
  selecting an arbitrary candidate. Semantic refusals map to correlated LRM replies under the
  active NAM profile. Intake of NAM FPL/CHG/DLA/CNL messages into the regional runtime is a
  separate caller integration.

- **OA-NAM-039** The regional shell applies FPL/CHG/DLA/CNL only from opaque `SessionAcceptedMessage`
  deliveries returned by the active NAM session ingress. A positive full flight key, plan ID,
  facility centre, and capture clock are supplied by verified source context; callsign, header
  number, or route text never creates or joins identity. FPL creates the authoritative `oa-flight`
  plan and an immutable resolved route revision in the existing regional `RouteStore`; CHG replaces
  only the route when Field 15 is present; DLA updates the revised departure time only; CNL cancels
  the plan. Duplicate, gapped, stale, missing-context, malformed semantic, over-capacity, and
  catalogue failures return correlated LRM responses and do not apply flight or route state.
  Accepted deliveries produce a correlated LAM value. Synthetic coverage exercises the ordinary
  framed-session ingress through the regional runtime flight and route stores. This does not
  establish a preferred-route or restriction database, operational network delivery, FAA approval,
  facility qualification, or a source-backed live full-day result.

## ACC-to-ACC framed-byte peer fixture (A7)
- **OA-A7-001** Two active facility sessions exchange Rev G RTI, RLA, RTA and LAM messages through
  the canonical encoder, four-digit transport frame, unframe and parser. Message numbers,
  sender/receiver and response references are preserved. Both receiving-center RTA acceptance and
  initiating-center RTA retraction are exercised. RLA is the protocol response to RTI; LAM only
  confirms computer handling of RTA. Neither is treated as proof of the other center's operational
  ownership state.
- **OA-A7-002** A framed LRM matched to an outstanding RTI is surfaced as that RTI's rejection
  (Rev G Part II B.1.8.1 and Table B-1); a subsequent RTI uses a new sequence number. This is a
  fixture-level later attempt, not an automatic retry or a Rev G-defined recoordination algorithm.
- **OA-A7-003** The peer fixture exposes the session's `First`, `InOrder`, `Duplicate`, and `Gap`
  classifications for framed RTI traffic, including a lower number after a gap; messages remain
  visible to the application with their classification (Rev G Part II B.2.1).
- **OA-A7-004** The locally configured response timer for a flight-planning FPL reports an
  unanswered message at its configured 60-second deadline. Rev G Part III §6.1 specifies under
  60 seconds for at least 99% of flight-planning LAM/LRM responses in normal operations; this is
  not an RTI/RTA decision timeout, for which §6.1 states a less-than-six-second interface
  communication maximum. A separate RTI test exercises a 100 ms local response-timer setting only;
  it does not claim Rev G sets that interval or implements the application-level VSP failure rule.
- **OA-A7-005** The framed peer delivers an EST followed by a CHG in sequence (Rev G Part II
  §§3.1.2–3.1.3). It asserts NAM transport ordering and parsing only; applying the amendment to
  `oa-flight` remains a separate caller integration requirement.
- **OA-A7-006** The regional adapter accepts an RTI only with an explicit existing full
  `FlightKey`, exact Field 31 facility/sector mapping, and caller-configured endpoint unit IDs;
  it never synthesizes GUFI or joins by callsign. It applies RTI/RLA/RTA/LRM receipts to that
  same full key and refuses a response whose 03(c) reference or peer facilities differ.
- **OA-A7-007** The adapter keeps NAM semantics distinct in the `oa-flight` operation mapping:
  RLA is an offer routing/update, target-originated RTA is acceptance, initiator-originated RTA
  is retract, and target LRM is failure. RTU is not converted to an ownership operation, and
  missing RTA/RTI timeout is not synthesized by the parser adapter.
- **OA-A7-008** Framed input reaches the handoff mapper only through a message token produced by
  the public `oa-nam::session::step` state machine: ATM handoffs require `Action::Deliver`, and
  RLA/LRM response handling requires `Action::Response` correlated to the outstanding RTI.
  Duplicate deliveries produce no flight operation. Sequence-gap deliveries remain visible to
  the application, are mapped according to their message semantics, and increment an explicit
  ingress gap counter; they are not silently discarded. Wrong-peer, discarded, unmatched-LRM and
  unmatched-response actions produce no flight operation. The adapter keeps no second
  message-number cursor and does not replace NAM timeout or acknowledgement behavior.

## Historical release replay comparison (oa-track canonical output)

- **OA-TRK-360** A tracker output row has one canonical byte form of 96 bytes: track address, time,
  position, velocity, turn rate, altitude terms, position and velocity covariance terms, model
  probabilities, flags, source-observed Mode 3/A code, its source time and same-time conflict state,
  every field little-endian at a fixed offset (`oa_track::canon`), floats as
  their IEEE bits with every NaN made the one fixed NaN first (`oa_math::canon_nan_f32`, whose sign and payload
  would otherwise differ between machines), nothing else zeroed or normalised. The same row
  gives the same bytes on every call, and the form built from a row in memory equals the form built
  from the column files of a spilled run.
- **OA-TRK-361** The digest of an output second is the SHA-256 of the canonical rows whose time
  falls in that Unix second, in the order the tracker emitted them; the chain hash of a second is the
  SHA-256 of the chain hash before it (32 zero bytes at the start), the second, its digest and its row
  count. A change to one second changes that second's digest and every chain hash from it on, and
  leaves the digests of the other seconds unchanged.
- **OA-TRK-362** The retained `write_canon` serializer writes the digest and canonical row files for a spilled
  run when output paths are supplied: the test verifies the digest header and rows, terminal digest, binary
  header, and rows grouped by ascending second while preserving emission order within each second. Current
  verification: `the_files_of_a_spilled_run_hold_the_digest_and_the_rows_grouped_by_second`
  (`crates/oa-track/tests/canon.rs:189-230`).

- **OA-TRK-363** Two runs of the tracker on the same input write byte-identical digest and rows files.

## Historical COMPASS export (oa-compass)

A tool crate (`tools/oa-compass`, class `split`) that writes one recorded UTC day of OpenATCA tracker output
and of ERAM tracks as raw ASTERIX CAT062 Ed 1.21 for OpenATS COMPASS. The conversion of a row to the values of
a record is core (`src/core`); the encoder glue, the files and the binary are shell. CAT021 export is not in
scope.

- **OA-TRK-370** The canonical row layout is tied to the spill column table at compile time: the
  fields tile bytes 0 to 84 of the row once each, entry `i` of the field table is column `i`, and
  every field range is checked before use, so there is no write that lands nowhere. Hex hashes
  parse only as 64 lowercase digits.
- **OA-TRK-371** A digest accepts at most 2^20 seconds and 2^20 rows in one second; a row that
  would pass either is an error and is not counted, and the rows-file writer therefore never holds
  a whole oversized second.
- **OA-TRK-372** The header of a rows file is checked in full (magic, version, row size, exact
  length), and the hash of a second's rows is computable from the rows alone (`hash_rows`).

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
- **OA-TRK-409** The retained canonical spill window writer emits only rows in the half-open requested
  interval, preserves repeated rows, and matches the corresponding subset from a full run.

## M5 close-encounter record (oa-encounter, tools/oa-encounter)

- **OA-ENC-023** The offline A8 conflict probe forecasts plan-to-plan conflicts, trial plans and
  special-use airspace entry from the shared route walk only (`crates/oa-flight/src/trajectory.rs`).
  These are offline screening results, not separation assurance.
  - **Profiles.**
    - `issue_trajectory`, `trajectory_profile_offsets` and `issue_trajectory_samples` share one
      route-walk implementation. The 5-, 10- and 20-minute outputs agree at those durations.
    - A profile holds its state epoch, the full 20-minute horizon at 30 s intervals, and the arrival
      time (in whole milliseconds) of every filed route vertex inside it.
    - A partial horizon, or a sample gap over 30 s, is invalid.
  - **Pairs.**
    - Two profiles are compared only when their state epochs match. Otherwise the result is
      `Unavailable`.
    - Both plans are evaluated at every time on the merged timeline.
    - Between samples, both aircraft are projected into an azimuthal-equidistant chart centred on
      the first aircraft and move in straight lines. Route vertices are samples, so no segment spans
      a turn. Between them this is a piecewise-linear approximation, not a performance model.
  - **Conflict.**
    - Loss is horizontal separation under 9,260 m together with vertical separation under 1,000 ft,
      over the whole 20 minutes.
    - The probe reports the earliest millisecond of loss, the minimum horizontal closest approach,
      and the vertical separation at that point. A tie keeps the earlier pair.
  - **Unavailable, never a fallback.** Any of these makes the result `Unavailable`:
    - an unavailable or degraded horizon;
    - a nonzero `over_capacity_unexamined`;
    - mismatched identity;
    - a missing altitude;
    - an invalid time axis.
  - **Trial plans.**
    - A trial plan is evaluated against the other active plan, and neither input changes.
    - Only the route or plan revision may differ from the active plan. GUFI, address, centre, track,
      cutoff, ownership, clearance, ETA target and age policy must match.
  - **Special-use airspace.**
    - The geometry comes with an active-time interval (half-open) and an MSL floor and ceiling. It
      is checked against a complete profile, at samples no more than 30 s apart, using geodesic
      positions and linear altitude.
    - `Entry` requires a sampled point strictly inside both the geometry and the altitude band.
    - Every uncertified case is `Unavailable`, never `Clear`: a boundary point, a tangent or
      unresolved segment, a schedule beyond a truncated tail, an unknown schedule or altitude, or
      an oversized geometry.

## M5 — Safety nets: state and inhibitions (oa-safety, oa-display)

Build order step 1 of docs/M5_DESIGN.md (rules 1 and 2). `oa-safety` is a core crate with no
allocation after start; times are nanoseconds, positions 1e-7 degree, altitudes feet.

### Net state (oa-safety)

- **OA-SAF-001** A net that has never reported reads as `Unavailable(NeverReported)`, one whose last
  report is older than the staleness limit (age strictly over it) as `Unavailable(StateStale)` with
  its age, and one whose report is dated after the query as `Unavailable(TimeInconsistent)`: a net
  that stops reporting is never shown as running. Extreme times do not panic.
- **OA-SAF-002** The staleness limit and the future horizon come from configuration with no default
  (a non-positive limit or a negative horizon is refused); an age equal to the limit is still current.
- **OA-SAF-003** Each net's state (running, degraded with reason, area and count, unavailable with
  reason) is reported with the age of the state, for every net, in a fixed order.
- **OA-SAF-004** A running net with at least one inhibition in force reads as inhibited, derived
  from the inhibition table (a net cannot report it), and a degraded or unavailable net keeps its
  state and shows the inhibitions in force as well.

### Inhibitions (oa-safety)

- **OA-SAF-005** An inhibition request is refused, counted and changes nothing when: the
  configuration has no positive maximum duration for the net (there is no default), the end is not
  after the start, the end is already past, the start is further ahead than the configured horizon
  (no horizon configured is refused too), the area is larger than the configured extent (likewise),
  the duration is over the maximum by one nanosecond (or
  overflows), the polygon is not valid, the altitude band is reversed, or the reason or author is
  empty, longer than its field or not printable ASCII. A duration exactly the maximum is accepted.
- **OA-SAF-006** A full table refuses the request and counts it; no inhibition is evicted, and an
  id is never reused.
- **OA-SAF-007** An inhibition is in force at `t` iff `start <= t < end`: the start instant is in, the end
  instant out, and an empty or reversed span is never in force. Tested at both boundaries and on an empty
  and a reversed span (`an_inhibition_is_in_force_from_its_start_to_just_before_its_end`).
- **OA-SAF-008** The altitude band is inclusive at both ends and empty when reversed. Tested at both
  boundaries and on a reversed band (`the_altitude_band_is_inclusive_at_both_ends`).
- **OA-SAF-009** The query names the inhibitions that hide an alert at a position, altitude and
  time: on the net, in force, the point strictly inside the area (a point on an edge or vertex is
  not hidden), the altitude in the band. An unknown altitude is hidden by none. The pure query
  logs nothing.
- **OA-SAF-010** Every suppression is recorded (net, inhibition id, time, position) in a bounded
  log; an entry that does not fit is counted as overflow, the suppression still applies, and no
  entry is evicted.
- **OA-SAF-011** Removing an inhibition before its end is an explicit action that names who did it,
  is refused for an unknown id or an invalid name, and is logged with the time and the name.
- **OA-SAF-012** An inhibition whose end has passed is reported once as an expiry event (review) and
  leaves the table; it no longer suppresses; creation is logged with the author.
- **OA-SAF-013** If the event log is full an expired inhibition stays in the table (counted, not in
  force) until the log is drained, then is reported once: no expiry is lost.
- **OA-SAF-014** A polygon of 3 to 32 vertices is accepted only if no vertex is at a pole or off the
  globe, no consecutive vertices repeat, no edge spans 180 degrees of longitude, no edge folds back
  over its neighbour, no two edges cross or touch and its area is not zero; point-in-polygon is
  integer arithmetic in 128 bits, correct for a concave polygon and at the extremes of the range.

### Display indications (oa-display)

- **OA-DSP-060** When every net is running with a fresh state, no inhibition is in force, every
  feed is live and the newest track update is within the limit, the safety build draws nothing at
  all, so a traffic frame (and each ZAU map frame, sha256 e34d3091...a062, 306bc3de...a0c3 and
  06dca517...ac84) is byte for byte what it was. Functions this build does not provide, when they
  have never reported, are named on one `NOT PROVIDED` line instead (OA-DSP-089).
- **OA-DSP-061** Every net that is not plainly running is one banner line (OA-DSP-089 orders them) in the alert colour above
  the other layers, under the legend strip, giving the name, state, reason, area, count and age of
  the state (and the inhibitions in force); numbers are capped so no line is cut; the banner is a
  function of the state alone, so it cannot be dismissed and ends with the condition.
- **OA-DSP-062** An inhibition in force is drawn as a closed outline in the alert colour with a label
  giving the net, the end time in UTC, the author and the reason cut to 16 characters; one not yet
  started or already ended is not drawn; the net's banner line reads inhibited with the count.
- **OA-DSP-063** The banner says `PICTURE FROZEN` with the age when the newest track update is at
  least the configured limit old, nothing one nanosecond before it, and says so when there has been
  no update; a limit that is not positive is refused. The limit is the profile's `frozen_limit_ns`,
  5 s by default (OA-DSP-092).
- **OA-DSP-064** A feed that is slow or lost is one banner line with its name and age, a live feed
  none, and more feeds than the display lists is refused, not cut (design ND-04).
- **OA-DSP-065** The worst state (64 inhibitions of 32 vertices, every net degraded with extreme
  numbers, eight lost feeds, a frozen picture) fits `safety_caps` and `MAX_SAFETY_WORK`, loses no
  text and rasterizes.
- **OA-DSP-066** The UTC date and time of an instant are integer civil time from the epoch,
  correct across leap days, the year 2000 and negative times, and total over every `i64`.
- **OA-SAF-015** A report dated before the net's stored one that is worse than it (unavailable over
  degraded over running) replaces its state at once and keeps the later time, and is counted; any
  other backdated report is refused and counted.
- **OA-SAF-016** A report dated more than the configured horizon after the report-time clock
  (including `i64::MAX`) is refused and counted, and the net reads `Unavailable(TimeInconsistent)`
  until a valid report arrives; the stored report is untouched, so no one timestamp locks a net out.
- **OA-SAF-017** A request is refused while the event log has no room for its record (creation: one
  slot, counted; removal: one slot, two for an expired inhibition still waiting, which then emits
  its expiry and then the removal), the inhibition staying visible.
- **OA-SAF-018** A start horizon and a maximum extent are required configuration (no default) and
  enforced to the unit: a start exactly at the horizon is accepted, one nanosecond more is not; an
  area exactly at the extent is accepted, one unit more is not.
- **OA-SAF-019** Suppressions lost to a full log mark the net degraded (`SuppressionLogFull`, with
  the count) for the rest of the session (OA-SAF-024); the total lost stays counted.
- **OA-SAF-020** The independent offline track monitor checks up to 128 caller-paired observations
  and claims against an explicit clock and local-frame motion envelope. It distinguishes a
  contradiction from missing, duplicate, stale, future, or unsupported evidence. A capacity refusal
  leaves the output untouched. The mutation fixture reports detected and in-envelope missed changes.
- **OA-SAF-021** A pair suppression names two distinct nonzero aircraft addresses, one existing
  alert's exact start time, a finite start/end window, reason and author. Addresses are canonicalized;
  only that alert instance is suppressed. Invalid or overlong requests and a full bounded table are
  refused and counted; expiry is exclusive at the end instant.
- **OA-SAF-022** Group suppression is available only when the facility's issued adaptation enables
  it and its purpose is a military special operation. Its bounded member set contains distinct
  nonzero addresses; an alert is suppressed only when both endpoints belong to that set, so every
  outsider pair remains active. Other purposes, a disabled facility policy, an invalid set or a full
  table are refused and counted.
- **OA-SAF-023** Every actual pair, group or area suppression records a bounded receipt with the
  canonical aircraft pair, the alert instance start, source and time; that receipt is the
  acknowledgement of that instance. A full receipt log counts the lost entry while suppression
  still applies and degrades the net. Acknowledgement does not resolve or close the detected
  conflict, and cannot carry to a later alert instance.
- **OA-SAF-024** Each net holds a count per degradation reason for the life of the table. A running net
  with any held reason reads degraded, naming the lowest-coded reason first, and the banner shows the
  others on one `ALSO` line, cut at 80 characters with `+N MORE`. Lost suppressions, rejected and
  out-of-date obstacles and refused weather are held this way, so no reason hides another.
- **OA-DSP-067** A newest track update dated after now is never fresh: the banner says `PICTURE TIME
  INCONSISTENT`.
- **OA-DSP-068** Any loss in the safety record (event log overflow, suppressions lost, expired
  inhibitions waiting, refused state reports, clipped texts) is a banner line `SAFETY RECORD
  INCOMPLETE` with the counts, second in the banner, and a net with suppressions lost reads degraded.
- **OA-DSP-069** A build that fails before drawing still draws the net lines and `SAFETY DISPLAY
  ERROR <code>` and returns the error (an alarm to the shell); a faulted list returns the error.
- **OA-DSP-070** A banner that does not fit the frame ends with `+N MORE STATES NOT SHOWN`, the
  count of hidden lines. Functions named on the `NOT PROVIDED` line are not counted.
- **OA-DSP-071** The banner box is opaque; targets whose symbol is under it are counted on it
  (`TARGETS UNDER BANNER: n`) and in the stats.
- **OA-DSP-072** The offline raw replay draws the newest observation of each address as of the
  frame, with no tracker.
  - **Eligible.** Only observations available to the caller as of the frame. Only the newest fresh,
    on-map observation of an address takes a target slot.
  - **After a gap.** A row with the ADS-B stale flag (no position in the 20 s before it) is a
    current position. It is drawn like any other. Its address is counted in
    `after_gap_addresses`, which is informational, not loss.
  - **Conflicts.** Latest observations that differ in time or position are refused and counted. A
    difference in the stale flag alone is not a conflict.
  - **Counts.** Age-stale observations and rows withheld until their receipt are counted
    separately.
  - **Frame.** The frame carries `RAW SURVEILLANCE ONLY`. A failed build makes its list unavailable
    to the rasterizer.
- **OA-DSP-073** The offline scope replay can show `FEED RADAR COVERAGE LIMITED` when same-instance
  interval counters report omitted work in radar association or initiation. The indication is
  independent of source freshness and does not total unlike or overlapping work counters. A
  decrease in a relevant counter is displayed as inconsistent health.
- **OA-DSP-074** Raw publication recovery verifies exact input, adaptation, receipt/settings and
  ordered-frame witness provenance before admitting an existing completed output prefix.
- **OA-DSP-075** Restart publication verifies completed prefix bytes without replacement and
  publishes only the ordered missing suffix and closed manifest. Partial staging and publication
  interruption must not silently replace completed files or accept damaged output.
- **OA-DSP-076** All cooperating publishers, including overwrite writers, hold one same-host
  exclusive lock through validation, removal and final publication. This is not distributed fencing
  or restoration of tracker/process state.

## M5 — Conflict alert (oa-ca, tools/oa-ca)

- **OA-CA-001** The horizontal loss interval of a pair is the solved quadratic `|r + v t| < H` inside
  `[0, T]`, from the closest-approach time and the perpendicular miss; the edges are strict (a pass at
  exactly `H` is not a loss), a relative speed under 5e-5 m/s is zero (inside for the whole look-ahead or
  never), the discriminant is handled exactly, and the smallest horizontal miss over the look-ahead is
  reported.
- **OA-CA-002** The vertical loss interval is `|dz + dvz t| < V` inside `[0, T]` with strict edges; a
  relative vertical rate under 5e-5 ft/s is zero; the smallest vertical miss over the look-ahead is
  reported (zero when the altitudes cross).
- **OA-CA-003** A pair is in conflict when the horizontal and vertical intervals meet in an overlap of
  positive length or both hold at `t = 0`; the prediction reports the time to loss (the start of the
  overlap, zero when current), both predicted misses and whether the loss is current; an alert carries
  its first and peak time to loss and the misses.
- **OA-CA-004** The horizontal minimum of a pair is the volume's plus both tracks' 95 % radii (a poor
  track widens the alert and never hides it); a row whose radius is not finite, is negative or is over the
  configured cap takes the cap and is counted.
- **OA-CA-005** The vertical minimum is widened by a named constant (100 ft) for each aircraft whose
  track is coasting or uncertain; the alert carries the coasting, uncertain, radar-only and
  identity-unconfirmed flags of either track.
- **OA-CA-006** A pair with an altitude unknown on either track is tested horizontally only and its alert
  carries `ALT_UNKNOWN`; a pair that is horizontally clear stays clear; an unknown altitude never removes
  a conflict (rule 4).
- **OA-CA-007** A track that had a known altitude and has none raises one `ALTITUDE_LOST` event, once per
  loss and again only after the altitude has returned and gone; the event log is bounded, counts what it
  loses and degrades the net.
- **OA-CA-008** The minima of a pair are those of the first configured volume whose area holds the
  midpoint of the pair and whose altitude band holds the mean altitude; a pair outside every volume uses
  the required default volume; with an unknown altitude the larger horizontal and the larger vertical
  minimum among the volumes whose area holds the midpoint AND the default volume apply, so an unknown
  altitude never gets a smaller minimum than any known altitude at that place. An area is a latitude and
  longitude box or an `oa-safety` polygon. The volume is chosen once per evaluation, from the midpoint and
  mean altitude now, and holds for the whole look-ahead: a pair that climbs or descends out of the band
  during the look-ahead keeps the minima it started with.
- **OA-CA-009** The candidate grid finds every pair inside its radius (look-ahead times the closing speed
  bound, plus the largest horizontal minimum and both 95 % radii), the same pairs for any grid cell size and
  at least those a brute-force exact test finds; a pair with both altitudes and rates known that cannot come
  within the vertical minimum in the look-ahead is skipped and counted; a pair with an unknown rate is not
  skipped.
- **OA-CA-010** The grid scan and the pair evaluation count their work against configured budgets; over
  budget the pairs are evaluated in order of the least lower bound on the time to reach the limit (the
  flat separation less the widest limit, over the sum of the ground speeds, a missing speed taken as the
  configured maximum; zero inside the limit), ties by separation now and then by track numbers, so a
  distant pair closing fast is not put behind a near pair moving apart; the remainder is counted as not evaluated, an open alert
  whose pair was not evaluated is kept alive and marked, and tracks not scanned, candidates dropped, rows
  over capacity and alerts not opened are counts that make the net degraded. A candidate table that fills
  keeps the pairs with the smallest current separation (ties by track numbers), whatever the scan order,
  with bounded work per pair, and counts each pair it gives up.
- **OA-CA-011** Each cycle publishes the net's state to the `oa-safety` table: running when everything was
  evaluated; degraded, with the count of every shortfall of the cycle (`BudgetExceeded` when work was left
  undone or lost, `InputMissing` for rows left out, lost before the cycle or altered; the cycle result gives
  the work and input counts apart), otherwise; unavailable (`SurveillanceLost`) for a cycle whose time is not
  after the last, and unavailable (`InputMissing`) when the configuration was refused (the batch tool exits
  rather than publishing it); a regional session on development settings publishes a cycle that would read
  running as degraded (`DevelopmentParameters`, shown as DEVELOPMENT SETTINGS), and a real fault of the cycle
  takes precedence; reports the table refuses are counted. A caller that lost rows before a cycle
  says so, and that cycle is not running. Lifetime `CycleStats` additions use checked arithmetic, saturate affected counts at `u64::MAX`, and set an explicit overflow flag; the normal summary reports overflow and remains degraded/incomplete rather than declaring a complete run.
- **OA-CA-012** One conflict is one alert from its first cycle in conflict to its last, ended when the pair
  has been out of conflict for the hysteresis (a return within it continues the alert, a later one is a new
  alert), with its start, peak (the smallest time to loss) and end.
- **OA-CA-013** An out-of-range configuration is refused with the name of the value: capacities, look-ahead,
  hysteresis, budgets, speed, radius cap, grid band, volumes (minima, altitude band, area), and a look-ahead
  and speed whose reach is beyond the bound the solver is proved for. A horizontal minimum below 926 m
  (0.5 NM) or a vertical minimum below 200 ft is refused as a unit error. Log capacities above 2^24, an area of
  more than 32 points and a configuration text above 1 MiB are refused; an allocation that fails is an
  error, never an abort.
- **OA-CA-014** A full alert log counts what it loses (`overflow`), the lost alerts degrade the net, and the
  consumer clears the log keeping the allocation and the count. Alerts ended when the run finishes and lost
  to a full log come after the last cycle's report: they are counted apart (`finish_dropped`) and the final
  net state is degraded with their count.
- **OA-CA-015** The alerts are a deterministic function of the rows: below the track capacity any row order
  gives the same alerts and counts; rows sharing an address are all left out, and rows with a bad position, a
  speed over the bound, a non-finite value or an altitude or rate out of range are refused, all counted. The
  summary also reports overlapping bad-row reason counts for latitude, longitude, velocity components,
  speed, altitude and vertical rate; these subsets are not additional rejected rows and must not be summed.
- **OA-CA-016** An explicit current GROUND report on either endpoint excludes the pair and is counted.
  A previously open alert ends with the ground-exclusion close reason, counted in that cycle's audit.
  Unknown ground state remains eligible. The regional consumer accepts GROUND only after the last
  ordinary position in source-time/receipt-sequence order; any later ordinary position clears it,
  including a geometry-rejected position that does not alter the tracker filter.
- **OA-CA-017** A pair with both altitudes known and a vertical rate unknown on either track is tested
  horizontally only (the rate is not assumed level), counted, and its alert carries `RATE_UNKNOWN`.
- **OA-CA-018** Proved (Kani, bounded): for every relative position, velocity, limit and look-ahead within the
  stated bounds, the horizontal solver returns no NaN or infinity and an ordered interval inside the
  look-ahead.
- **OA-CA-019** Proved (Kani, bounded): the same for the vertical solver and the vertical miss, which is not
  negative.
- **OA-CA-021** Proved (Kani, bounded): an unknown altitude never removes a conflict: whenever a pair is in
  conflict with the altitude known it is in conflict with it unknown, starting no later and no less current.
  (Kani proof `ca-unknown-altitude`.)
- **OA-CA-027** The conflict decision (both intervals together) agrees with a brute-force scan of sampled times
  within 1 m (1 ft vertically) over tens of thousands of pseudo-random pairs: every pair with a sampled time
  more than the tolerance inside both limits is a conflict, and a conflict that no sampled time shows is an
  overlap shorter than one scan step; the pairs include stationary and level ones, pairs inside both limits
  now by a hair, and pairs at the limit and at the end of the look-ahead. Not proved: the bounded proofs of
  this decision did not finish in an hour.
- **OA-CA-028** A pair inside the horizontal limit now, or inside the vertical limit now, always has a
  loss interval of that kind, current, starting at zero and ending inside the look-ahead. This holds even
  when the rounding of the solution puts the end of the interval a hair before zero; the exact edge is not
  inside.
  - The horizontal solver is split at the square root, in the same arithmetic and the same order as the
    unsplit code (`crates/oa-ca/tests/split.rs`: bit for bit against 2,400 vectors from the unsplit code at
    commit 4eee1aa, in `tests/golden/`, and against a copy of it on a million inputs).
  - Proved with Kani, bounded:
    - the squared speed and the discriminant stay within their bounds (`ca-horizontal-now-bounds`);
    - the time of closest approach is finite and bounded when the speed is not zero
      (`ca-horizontal-now-approach`);
    - the square root of a finite discriminant in `(0, 4e19]` is finite, not negative and at most 7e9
      (`ca-horizontal-now-sqrt`);
    - from any root under that contract, the span of a current pair is current (`ca-horizontal-now-root`).
  - Tested, not proved:
    - the decision of the first step, `step_of`: a current pair gets a current span or a root step with a
      positive discriminant. Tested at margins from 1 m to 1e-12 m and on 40,000 random inputs over the
      domain the bounds proof covers;
    - the hand-off between the two steps: the first step's output meets the root step's contract, on
      400,000 bounded inputs. A proof of the real `horizontal_step` does not finish in ten minutes.
- **OA-CA-029** A prediction is made from the horizontal and vertical spans, then their conflict span, the
  two misses, and `prediction_of`.
  - Proved with Kani, bounded:
    - the conflict span of any ordered horizontal span and a bounded vertical part, through `meet`, is
      finite and ordered inside the look-ahead (`ca-predict-span`);
    - the vertical miss is finite and not negative (`ca-vertical-span`);
    - the closest point of the horizontal miss is finite, within 5e7 m of the origin, at a time inside the
      look-ahead (`ca-horizontal-miss-point`);
    - the horizontal miss, the exactly rounded square root of `x*x + y*y` at that point, is finite and not
      negative (`ca-horizontal-miss`, on the real function). At most 5e7 m on each axis, the sum cannot
      overflow.
  - Tested, not proved:
    - `prediction_of`: the time to loss is the span's start, or zero for a current span, and lies inside the
      look-ahead; the misses are carried unchanged, a NaN vertical miss included. Tested on edge cases and on
      40,000 random spans and misses;
    - the miss agrees with `oa_math::hypot` to 2 units in the last place wherever the larger coordinate is
      at least 1e-150 m, and to 1e-150 m below that, where the squares underflow (`tests/miss.rs`, on the
      real function).
  - The chain rests on the exact rounding of `oa_ieee::sqrt`, as the root proof of OA-CA-028 does, and on no
    other library contract; the crate no longer calls `hypot`.
  - Beyond about 1e154 m the square overflows to infinity, far outside the bound the configuration check
    enforces (OA-CA-013).
- **OA-CA-033** The prefilter never rejects a pair that the exact test would accept, at any latitude
  up to 85 degrees, in either hemisphere and across the antimeridian. Each pair is judged on its own
  radius and latitudes, so one fast or uncertain track no longer limits the latitude of every other
  pair:
  - A pair uses the flat-earth separation only while that over-estimates the distance by less than
    the margin, that is while the larger tangent of the two latitudes times the pair's radius is at
    most 0.02 of 6,356,752 m.
  - Otherwise it uses the chord between the two positions on a sphere of 6,356,752 m. That sphere is
    no larger than the Gaussian radius the exact test uses anywhere, so the chord is never longer than
    the exact distance. Such pairs are counted (`pairs_chord`); they are not a shortfall.
  - Rows above 85 degrees are still evaluated, but are counted (`rows_high_lat`) and degrade the net
    (`InputMissing`), because the cell search is shown complete only up to 85 degrees.
  - A 95 % radius that is unusable or above `r95_cap_m` is held to the cap and counted (`r95_clamped`),
    and degrades the net, as before; a radius exactly at the cap does not.
  - The development configuration's cap is 100 km. On the national hour of 19 November 2026 it bound
    9 rows in 3,601 cycles, against 26,872 at 20 km.
- **OA-CA-034** What is proved and what is tested for OA-CA-033:
  - Nothing in it is proved. Tested by deterministic random pairs in `grid::tests`:
    - the squared chord of two vectors with components in [-1, 1] is finite and not negative;
    - the chord is never longer than the exact distance the evaluation uses, on 200,000 pairs up to
      85 degrees and 400 km apart, the smallest ratio being 1.000000068;
    - where the flat test is valid it accepts every pair the exact projection accepts;
    - the chord is symmetric and zero for one point;
    - the flat test's validity only narrows as a tangent or the radius grows. A proof of this did not
      finish in ten minutes.
  - Tested in `tests/ca.rs` through the full grid and cycle against an exact oracle:
    - a pair at its reach at the tangent point, up to 85 degrees, both hemispheres, three band sizes;
    - pairs across ±180 degrees at 60, 75 and 84.9 degrees, found at 0.99 of their reach and not at
      1.05.
  - The cell-search reach is shown numerically and by these tests, not by an analytic proof.
- **OA-CA-035** The cycle that uses the facility inhibition/control table records area, pair and
  group suppression receipts for actual conflicts. A suppressed conflict remains in detector state
  under its original alert start with a current presentation-suppressed flag; when the finite control
  ends, that same instance is presented again and the flag clears. The report separates detected,
  suppressed/acknowledged and presented pair cycles; lost receipts and refused lookups are counted
  and degrade the net.
- **OA-CA-036** The adaptation API issues and verifies a v3 package bound to an independent manifest pin
  and a CA preset component. The shared core parser checks the schema and facility and returns typed volumes
  and alert-control policy. A regional session started from an issued package parses the package's preset
  for the package's facility and runs conflict alert on its default volume and ordered volumes
  (`ca_preset_apply`). A package without a preset, a preset for another facility, or a preset that fails
  parsing or the volume checks refuses startup; there is no fallback to development settings. The preset
  carries no look-ahead or hysteresis, so those stay at the session values (120 s, 3 s), and its
  alert-control policy (suppression limit, military group suppression) is parsed but not applied. The run
  settings record the volumes and look-ahead in use, `CA_source` (`preset` or `development`) and, for a
  preset, its SHA-256.

## SWIM STDDS terminal data (oa-stdds)

- **OA-STD-001** Classifies a message by its root element and namespace into a product kind: TAIS
  `TATrackAndFlightPlan`, SMES/ASDE-X `asdexMsg` by its first report child (Cat11 `positionReport`,
  Cat10 `adsbReport`, Cat10 `mlatReport`), the other STDDS terminal-entities namespaces (APDS, ISMC,
  RVR, TDES, any other), and the FIXM-mediated `MessageCollection` by `metadata@messageType`. Element
  names and structure follow the FAA's public FIXM-Mediated STDDS Data Overview v2 (mapping tables,
  sections 2.3.1 to 2.3.4) and the STDDS R6P2 release notes (sections 4.2 to 4.5); no real STDDS message
  was available, so every unit and name marked ASSUMED in the crate docs awaits confirmation on real data.
- **OA-STD-002** A message of no known kind is counted by kind and its root name and namespace are kept
  in a bounded table; it is never an error.
- **OA-STD-003** A TAIS message parses into typed records with `src` and, per `record`, every track field
  (`trackNum`, `mrtTime`, `lat`, `lon`, `reportedAltitude`, `vx`, `vy`, `vVert`, `reportedBeaconCode`,
  `acAddress`, `status`) and flight-plan field (`acid`, `acType`, both beacon codes, both altitudes,
  `airport`, `runway`, both flight-rule fields, `ECID`, `sfpn`, `ptdTime`, entry and exit fix, `type`,
  `status`, `delete`, `suspended`) in fixed integer units named in the field (1e-7 degree, Unix ms, feet,
  cm/s, feet per minute); no floating point is used.
- **OA-STD-004** A field absent from a record clears only its own presence bit and is no error; a
  position or velocity half without a readable partner is refused as an incomplete pair.
- **OA-STD-005** A field that is present but malformed (syntax, range, empty, too long) is a counted
  error naming the field and the byte offset of its element; the record is kept, the field is absent and
  its bit is set in the record's error word, the other fields are intact, and nothing is defaulted.
- **OA-STD-006** A field given twice in one record is a duplicate error at the second element and keeps
  neither value.
- **OA-STD-007** A latitude without a readable longitude, or the reverse (a delta-encoded message), is refused
  as an incomplete position pair in both TAIS and SMES, and so is a vx without vy or the reverse; neither
  half is kept, and the other fields of the record are kept.
- **OA-STD-008** Values are checked exactly: beacon codes are four octal digits, Mode S addresses exactly 6
  hex digits, decimals take no sign, exponent or spaces and round half away from zero, and each range
  (latitude +-90, longitude +-180, altitude -2,000 to 100,000 ft, velocity +-3,000 m/s, vertical rate
  +-30,000 ft/min) accepts its edge and refuses one past it.
- **OA-STD-009** Timestamps are strict ISO-8601 UTC (`Z` or `+00:00` only, real calendar dates, no leap
  second, years 1970 to 9999) read to Unix milliseconds; anything else is refused.
- **OA-STD-010** A field the sender marks `r="1"` is absent and counted as invalidated, not an error.
- **OA-STD-011** The records per message are limited (`Limits::max_records`); a message over it is refused
  whole with the offset of the first record over, and nothing from it is kept. Field errors past
  `Limits::max_errors` are counted as dropped, while each record's error word keeps every bit.
- **OA-STD-012** Input the XML reader refuses (truncated, DOCTYPE, bad bytes) is refused whole with the
  reader's byte offset and counted; every truncation and every single-byte deletion of every fixture
  returns a result without panicking.
- **OA-STD-013** Elements outside the known structure are counted per path in a bounded table (overflow
  counted too), only the topmost element of an unknown subtree is counted, and they are never errors;
  known elements that are deliberately not read are not counted as unknown.
- **OA-STD-014** An ASDE-X Cat11 `positionReport` parses into a typed report with `airport`, time,
  position, altitude, heading, speed, velocity, vertical rate, sequence and track numbers, Mode S address,
  Mode 3/A code, callsign, aircraft type, runway and target type; the Cat10 `mlatReport` and `adsbReport`,
  the FIXM-mediated forms and the other STDDS products are classified only.
- **OA-STD-015** A message of a classified-only kind returns its kind and is counted, with no record.
- **OA-STD-016** The statistics count messages per kind, refusals per reason, field errors per kind,
  records, records with errors, empty records, and per-field presence and refusal counts for TAIS and
  SMES; they hold counts only, never a message value.
- **OA-STD-017** A typed parser called on a message of another kind returns `WrongKind` with that kind and
  counts it, with no byte offset.
- **OA-STD-018** Parsing is deterministic: the same bytes give the same records whatever was parsed in
  between, and a parser and a statistics accumulator are reusable.
- **OA-STD-019** A `record` with no known field is kept with no bits set and counted as empty.
- **OA-STD-020** Element text is trimmed and its character references and CDATA are decoded before it is
  parsed.
- **OA-STD-021** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days
  that do not exist (the table shared with the other crates' calendar helpers).
- **OA-STD-022** The namespace version (`vN-M`) is never compared, so a version change does not break
  classification, but the shape of the namespace (`...:terminal:entities:vN-M:service:name`) is.
- **OA-STD-023** Message frames of a recorded feed parse to the same counts as the same bytes parsed
  directly; the summary example reads such a feed (raw or gzip) and prints counts and schema names only,
  never a position, identity or time.
- **OA-STD-025** Forms the real feed uses are accepted: a decimal with up to 24 fraction digits (a heading
  printed as a binary double, still range checked), a callsign with an inner space, a runway with `*` or `+`,
  a flight plan status word up to 16 characters (`terminated`), and the sender's no-value words
  (`unavailable` for the vertical rate, `unassigned` for an entry or exit fix) as an absent field counted
  as present-empty, not an error. Encoding-damaged text (U+FFFD) and any other word stay refused.
- **OA-STD-026** An element with no text is a counted `present_empty` field, not a field error, for
  `flightPlan/rawFlightRules` (the real feed prints it empty as its normal absent form); every other field
  keeps an empty element as a refused field. A record with only present-empty fields is not an empty record.
- **OA-STD-027** The TAIS `track/pseudo`, `track/frozen`, `track/new` and `track/adsb` decode as booleans
  (`true`, `false`, `1`, `0`); the stats keep a `[false, true]` count per flag, which the summary prints (the
  flags are not identifying). `track/adsb` is the candidate radar-only marker.
- **OA-STD-043** The TAIS `track/coast` decodes as a boolean like the other track flags (`true`, `false`,
  `1`, `0`; an element is no longer skipped): absent stays absent, a present but unreadable value is a counted
  field error and the field is absent, and the stats keep its presence count and a `[false, true]` count
  (fifth flag), which the summary prints.
- **OA-STD-044** A numeric field, identifier or track flag absent from a TAIS or SMES record decodes
  as absent, never as 0 or false; beacon code 0000 and address 000000 are values, not absence.
- **OA-STD-045** A latitude/longitude or vx/vy pair with one half absent or unreadable keeps neither
  half and is counted as an incomplete pair.
- **OA-STD-046** SMES `nic`, `sil` and `NACp` decode in range (NIC and NACp 0 to 11, SIL 0 to 3; out of
  range is a field error), TAIS flight-plan `delete` and `suspended` decode as booleans, and every other
  skipped path is counted per path.
- **OA-STD-047** A Mode S address is exactly six hex digits; any other length is a counted field error.
- **OA-STD-028** The TAIS record header decodes: `recType`, `recSrc`, `recSTARSSrcID` as codes,
  `recSTARSTimestamp` as milliseconds since midnight (ASSUMED from the observed digits; range 0 to 24 h) and
  `recSAFAReceiptTime` as ISO-8601. The stats count the latency (receipt time of day minus STARS time of
  day, wrapped into a day and folded into -12 h to 12 h, so a skew is negative and a midnight crossing small) in ms buckets, the records lacking a time, and the distinct `recSTARSSrcID` values,
  never printing a time or an identifier.
- **OA-STD-029** The five service-status roots in the `...:vN-M:status` namespace (`AirportDataServiceStatus`,
  `TerminalAutomationInformationServiceStatus`, `TowerDepartureEventServiceStatus`,
  `SurfaceMovementEventServiceStatus`, `STDDSStatus`) classify as kind `stdds-status`; the service name and
  state are decoded (the root's `serviceStatus` text, or the top-level `p@k` ending in `Status` or `State` with
  its `v` for `STDDSStatus`) and counted as a value histogram. Any other root of that namespace is unknown.
- **OA-STD-030** An `AssetMessage` in the `https://mmixm.aero/base/` namespace classifies as kind `mmixm-asset`
  and is counted, not decoded.
- **OA-STD-031** ASDE-X `status/*` sub-elements other than `vertRate`, `nic`, `sil` and `NACp` are skipped and
  counted per path.
- **OA-STD-032** A refused field is diagnosed by its text's shape (length and the first 12 character classes
  with runs collapsed), kept per field and error kind in the stats and printed by the summary; no value is
  kept or printed.
- **OA-STD-033** A message is counted once: `messages == sum(kinds) + errors[xml]` after every refusal path;
  a refusal after classification adds to `errors` only; a direct `parse_tais`, `parse_smes` or
  `parse_status` call counts its records and refusals but never a message. The records read before a
  too-many-records or too-deep refusal are counted.
- **OA-STD-034** The message-level `src` (TAIS) and `airport` (SMES) follow the field rules: `r="1"` marks
  them absent and counted, a duplicate keeps neither and is a counted field error, a bad value is a counted
  field error.
- **OA-STD-035** The latency (receipt time of day minus STARS time of day) is folded into -12 h to 12 h:
  a true midnight crossing is a small positive latency and a skew of seconds counts in `<0`.
- **OA-STD-036** Integer fields (TAIS altitudes, `vVert`, `recSTARSTimestamp`, SMES `vertRate`) take whole
  numbers only: no fraction, no `+`, no `-0`, no leading zero beyond a single `0`; the counters (`trackNum`,
  `sfpn`, `seqNum`, `track`) take no leading zero. More than 12 digits is out of range. The SMES altitude is
  a decimal in the real feed and keeps rounding to feet.
- **OA-STD-037** A bound is compared with the exact decimal before rounding (so 90.00000004 degrees is out
  of range though it rounds to 90); a heading is at least 0 and below 360 (a value that rounds up to
  360.00 is stored as 0).
- **OA-STD-038** A fraction finer than a millisecond is rounded half up on its fourth digit with a carry
  into the second, minute and day (not truncated).
- **OA-STD-039** A status key or value longer than 64 bytes is counted (`status_key_too_long`,
  `status_value_too_long`), an empty one or one past the per-message limit in `status_dropped`, and a state
  past the table of distinct values in `status_table_overflow`; none is silent.
- **OA-STD-040** Only elements with no namespace or in the root's namespace are fields (the real feed's
  children are unqualified); an element in another namespace is unknown, counted, and nothing below it is
  read.
- **OA-STD-041** An `r` attribute other than `"1"` or `"0"` is a counted field error; an unknown element
  path is stored cut to 120 bytes.
## M4 flight data: the per-flight record (oa-flight, oa-flight-sfdps)

- **OA-FLT-001** A flight is keyed by its GUFI, or by the TFMS key (callsign, departure, arrival) where a source has no GUFI; a
  key with a missing part (a zero GUFI, an empty callsign, departure or arrival, or a GUFI key carrying TFMS parts) is refused
  as a bad key; one key is one flight and a GUFI flight is never a TFMS flight.
- **OA-FLT-002** The assigned, interim and requested altitudes are separate fields. Each holds a form: one altitude, VFR on top
  plus an altitude, VFR with no number, a block (assigned only), an altitude at a named fix (assigned only), or explicitly none
  (interim only). A form the field cannot hold, an out-of-range value, an unused number that is not zero, an altitude operation
  with no altitude, or an at-fix altitude without its fix is refused as a bad value and changes nothing.
- **OA-FLT-003** Every field records when it last changed (the source's time), when it became available and the message it came
  from; stating the value the record already holds changes nothing, not even the stamp.
- **OA-FLT-004** An operation is available no earlier than its stamped time plus the measured lag floor and no earlier than any
  operation before it (the clock never goes back); one stamped later than its receipt by more than the allowed clock
  difference is refused as a bad time.
- **OA-FLT-005** The plan lifecycle (proposed, active, departed, completed, cancelled, dropped) allows exactly the stated steps:
  proposed goes to active, cancelled or dropped; active departs, completes, is cancelled or dropped; departed completes or is
  dropped; dropped is reinstated by an active plan or completed or cancelled; completed and cancelled are final and a repeat of
  the same end is a restatement. A step back, a step that skips one, or an operation on a flight or plan that is not there
  (an operation other than setting a plan, which makes the flight) is refused and leaves the state; so is an amendment to a
  flight whose plans have all ended. A refused operation never makes a flight. The one way past an ended plan is the refile
  of OA-FLT-008.
- **OA-FLT-006** Every refused operation is counted by operation and reason and listed with its key, times, message and the
  state it found; a full list counts the entries it could not hold, so the counts stay exact whatever the list holds, and
  operations equal applied plus unchanged plus refused.
- **OA-FLT-007** A flight holds one plan view per reporting centre, because each centre reports its own status for the national
  plan; a second centre's proposal after the first one's activation is not a step back; a dropped view reinstated is counted;
  more centres than views are refused, never evicted.
- **OA-FLT-008** Two plans for one flight are listed as conflicts: a different plan identifier on a live plan, and the key filed
  again, which is a plan setting a plan identifier new to the flight on a view whose plan had ended (the view takes the plan) or
  for a centre the flight has no view for while all its plans have ended (a new view). This is the only way past an ended plan.
  A plan for a new centre on a flight whose plans have all ended with a plan identifier the flight already has, or none, is
  refused as terminal.
- **OA-FLT-009** An aircraft address held by two live flights, and a callsign, departure and arrival held by two live flights,
  are each listed as a conflict naming both; both flights stay in the table; the address lookup returns the latest claimant and
  a flight whose plans ended is no conflict.
- **OA-FLT-010** A handoff is offered, optionally updated, accepted and completed when the owner becomes the accepting unit, or
  is retracted, fails or ends in the accepting unit taking control; an offer does not move the owner; a step with no handoff
  pending, a second offer while one is pending, and an update or a different acceptance after acceptance are refused.
- **OA-FLT-011** A change older than the value a field holds is refused as stale and one at the same time with another value is
  refused (the earlier stays); an older restatement of the held value is no error; the rule holds for altitudes, the plan state
  and ownership.
- **OA-FLT-012** A flight leaves the table only by a removal that is written to the removal log first; a full table refuses a new
  flight and evicts none; the sweep retires flights whose plans ended or that went silent, logged each, and removes none when
  the log has no room.
- **OA-FLT-013** After every step of every sequence of up to four operations over a fixed alphabet covering every operation kind,
  and of random sequences of sixty operations, the audit of the table holds: keys, indexes and chains, views, altitude forms,
  handoff units, stamps against the clock and the logs.
- **OA-FLT-014** Over random sequences, a flight has at most one plan view per centre, flights created equals flights held plus
  flights removed, and every removal is in the removal log.
- **OA-FLT-015** The same operations in the same order give the same table, logs included, and the same digest after every step.
- **OA-FLT-016** The table allocates nothing after it is made: the capacity of every collection is unchanged by twenty thousand
  operations with sweeps.
- **OA-FLT-017** The SFDPS adapter turns one decoded message into the operations it carries and no others: the plan from the
  status, a departure from an actual departure time on an active plan, the assigned, interim and requested altitudes with
  their forms (an interim stated as none is the state "none", not a number; VFR is never a number), the controlling unit,
  the aircraft address and the identity, and one doubt operation for fields it could not read (OA-FLT-045); each
  carries the message's own time and the time it was received.
- **OA-FLT-018** A controlling unit the FAA gives as unknown makes no owner operation, a handoff `receivingUnit` with no event
  makes no handoff operation, and a handoff event missing a unit it needs makes none; each is counted, and the owner or handoff is marked in
  doubt (OA-FLT-045). The handoff events
  make their own operations: offer, update, acceptance, retraction, failure and taking control.
- **OA-FLT-019** A replay reads SFDPS recordings in receive order into the record, counts the lag of every message (received
  minus stamped), skips frames before the window and ends at the first frame after it, and announces each operation's
  availability time to the caller before applying it, so a question asked as of a time sees only what had aged in.
  The report retains reader errors and sealed-frame counts encountered before a bounded window ends. With no rows the lag
  prints `none`, as do the first and last receive times with no frames.
- **OA-FLT-022** The operations of one message share its time and its message number and are not a tie on a shared stamp: a plan
  made active and then departed in one message, and an owner and the handoff it ends, all apply; another message at the same
  time with another value is still a tie. An owner older than the handoff it would end leaves the handoff and its stamp as they
  are and is counted. A question is not advanced past an operation refused for its key or its time. Taking control, once a unit
  has accepted, is by that unit.
- **OA-FLT-023** The SFDPS replay tool refuses a recording directory the shared sealed-data guard names, before it lists or
  opens anything, and exits 2; every recording it reads is opened through the same guard.
- **OA-FLT-025** `flights_flying_by_callsign` returns how many flights state a callsign and are flying
  (a plan proposed, active or departed; not ended, not dropped), and the first of them. An empty
  callsign names no flight. The join of an ADS-B track to a flight by callsign is not built.
- **OA-FLT-029** The adapter makes a callsign upper case and trimmed, and the replay keeps the latest position of each flight,
  bounded, as of the time it ages in.
- **OA-FLT-030** Where several flying flights state one callsign, all with the same departure and arrival, the callsign join may take
  the one with the newest plan stamp (the later stamped time of any plan view, then the later message, then the larger GUFI), the
  same one whatever the order the flights arrived in, and counts it as one aircraft with several plans; with another route among
  them, or a route not stated, they stay rejected as several live flights.
- **OA-FLT-031** The replay remembers the time of the latest refile conflict of each flight, bounded.
- **OA-FLT-033** The core lists every flight that claims an aircraft address, newest first, by walking the chain of the address
  index, bounded by the table, and counts them all.
- **OA-FLT-040** The replay drops the position and the refile time of a flight when the table removes the flight; positions held,
  positions refused (table full), refile times held and refiles refused are printed, also at zero, and so are positions left out for
  a parent-message stamp too far ahead of receipt or a position stamp later than its availability time; the two timestamp
  rejection counts are separate. Positions without a time and stale positions are printed too (OA-FLT-047). A rejected position does not replace the last usable position.
- **OA-FLT-041** A flight's own position counts only when stamped at or before the question and no more than 120 s before it.
- **OA-FLT-043** H2 optional SFDPS replay observation retains source and receive time separately, identifies rows by stream/decoded-offset/row rather than recorder-sequence equality, and emits normalized operations, exact engine outcomes and resulting owner/handoff/altitude state. It is observed-state compatibility evidence, never independent controller prediction agreement.
  Operation kinds run 1 to 18; kind 18 is the doubt operation.
- **OA-FLT-044** H2 replay observations have explicit frame, row, event and output-byte budgets, a 64 GiB aggregate reservation of full opened input-file lengths (compressed on-disk bytes for `.oaf.gz`, plain bytes for `.oaf`), a 64 GiB decoded-byte budget and a 20,000,000 reader-step budget. The reservation is calculated from the actual guarded descriptors before any input bytes are read; per-input `reserved_bytes` is distinct from `bytes` actually read, which may be a prefix at the selected window end. A backwards window is rejected before output creation and by the shared audit replay entry point. A cap or sink failure stops with incomplete evidence and retained counters; a completed calculation means the selected compatibility window completed, not that every source file reached EOF, and does not imply qualified input or controller behavior. Audit state is single-use and starts empty.
  Messages not decoded make the footer `INCOMPLETE` (OA-FLT-046).
- **OA-FLT-045** A field the SFDPS decoder refused, or an owner or handoff unit given as unknown, is
  marked in doubt on the flight (status, assigned, interim, requested, owner, handoff); the held value
  stays but is never used as sure. A valid value clears the mark. The session view carries the marks;
  a workstation entry authorized by the owner or the handoff is refused as `OWNER IN DOUBT` or
  `HANDOFF IN DOUBT`; a clearance in doubt reaches the predictor as unavailable and an owner in doubt
  as unknown.
- **OA-FLT-046** SFDPS messages the decoder could not fit are counted as `not_decoded`; a run with any
  is `INCOMPLETE` in the report and in the audit footer.
- **OA-FLT-047** A position with no time is counted as `no_position_time`, and one more than 60 s older
  than its message as `position_stale`; neither replaces the held position.
- **OA-FLT-042** Clearing an assigned altitude is represented as the explicit nil form with zero bounds and its own source stamp; it is not converted to VFR or an unstated altitude.

## Sealed hold-out guard (oa-sealed, tools/sealed_guard.py)

The hold-out data used to score the system is sealed: no development tool may read it. These
requirements protect the integrity of scoring, not an operational function.

- **OA-SEAL-001** The sealed data is listed once, in `crates/oa-sealed/sealed_paths.txt`, under
  the data root `$OPENATCA_DATA`: the `seal` entries, the days of OA-SEAL-010 and the windows of
  OA-SEAL-011.
  - The Rust guard compiles the list in. The Python guard reads it.
  - Both parse it to the same set.
  - A list that does not parse refuses every path.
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

## Regional offline integration (tools/oa-regional-session)

This is a bounded normalized-input composition, not facility, deadline or operational qualification.

- **OA-REG-001** Authoritative normalized flight updates execute actual flight operations; offer and acceptance preserve current ownership, and only a valid take transfers it. Clearances and stale refusals retain source evidence.
- **OA-REG-002** Track/flight joins use positive full aircraft addresses and retain all claimants; ambiguous joins and future snapshots cannot select a flight for prediction.
- **OA-REG-003** Surveillance and route events cannot manufacture flight identity bindings. Flight source/availability timestamps require exact millisecond precision rather than silent truncation.
- **OA-REG-004** All collection capacities and overflow counters remain visible. Each completed frame uses the same emitted observed state epoch for actual conflict alerting and scope, with flight and route evidence frozen at its receipt cutoff.
- **OA-REG-005** Bounded filed route text retains its exact bytes and provenance. Reconstructing the admitted prefix gives identical subsystem evidence; later amendments cannot change earlier frames.
- **OA-REG-006** Normalized event kinds must match their source categories. A newer route/plan mismatch blocks fallback; an execution failure poisons the session until fresh prefix reconstruction.
- **OA-REG-007** Feed loss remains visible while coasting traffic retains identity. Transport receipt and accepted measurement freshness are distinct evidence.
- **OA-REG-008** Input/output paths and source/receipt timestamps obey the sealed-data guard. A new closed run records input, adaptation, executable, settings and per-frame evidence hashes; incomplete runs have no valid completion marker.
- **OA-REG-009** Local controller requests preserve receipt/source sequence order with authoritative flight updates. The bridge checks full displayed and current identity, generation, command/track freshness and actor authority; every queued request is completed explicitly, and invariant failure poisons the session.
- **OA-REG-010** Default process recovery drills kill synthetic workers before apply, after apply and around authority acceptance, reconstruct identical admitted prefixes, fence stale/duplicate generations and bound stalled-worker cleanup. This is same-host recomputation, not an external exactly-once guarantee.
- **OA-REG-011** The composed MSAW core receives the current tracker epoch and the age of its last accepted barometric observation. Missing or stale altitude and missing coverage remain explicit; horizontal receipts cannot refresh altitude evidence. An ADS-B aircraft that is not on the ground and has no usable barometric altitude (absent, geometric only, or outside -2,000 to 100,000 ft) is tracked horizontally with its altitude unknown; it is never published with a geometric altitude, and its reported vertical rate is dropped with the altitude. Only an emitter category of surface vehicle or obstacle (C1 to C5) keeps such a row out of tracking, and that row is counted.
- **OA-REG-012** MSAW provider failure publishes unavailable without evaluating partial floor samples, preserves alert evidence and permits tracking, observed conflict alerts and scope presentation to continue. Synthetic floor/weather requires an explicit option; supplied sources retain hashes and receipt evidence.
- **OA-REG-013** Bounded recorded ADS-B and SFDPS imports preserve exact native receipt provenance, admit events no earlier than the next whole-second cutoff, retain source timestamps and count unsupported, malformed, sealed and capacity-refused work, and rows withheld from tracking as surface vehicles or obstacles (`adsb_surface_obstacle_no_baro`). Closed imports use guarded new outputs and a completion marker written last.
- **OA-REG-014** Vertical profile integration is opt-in and uses only explicit eligible performance evidence for the exact full flight key. Missing, duplicate or foreign evidence has a visible per-flight refusal and cannot change horizontal forecasts or observed safety nets.
- **OA-REG-015** Operated replay selection checks the exact displayed address, generation and full identity; refusal clears selection and remains visible. Bounded console redraws replace only control primitives, preserve the observation epoch and safety presentation, and retain selection/input evidence.
- **OA-REG-016** The operated recorded-session console caps action parsing, inserts explicitly bound local commands in source order with sequence audit, refuses stale or ambiguous targets, and closes a manifest only after frame and journal files are durably written. Script-mode CLI tests verify accepted commands, visible refusals and every listed output hash; native input is accepted only on the active VT and idle polling is not input loss.
- **OA-REG-017** Recorded ADS-B source rows and SFDPS decoded rows are classified before normalized output is committed. A refused item retains a source-local frame/row locator and class-partition accounting; healthy sibling items continue, while queue overflow is surfaced as immediate manual handling. Classification occurs after bounded work and is not parser preemption.
- **OA-REG-018** Runtime flight, route, and surveillance items are staged before accepted state mutation. Known malformed, unsupported, and bounded-capacity refusals enter class-partitioned quarantine without changing that item's accepted state; a following healthy item may commit. A rejected filed-route amendment retains a bounded full-key availability fence for as-of queries, so no older route becomes current at a cutoff after the refusal. Unexpected internal and whole-batch finish failures still poison the runtime; quarantine timing is observational and does not preempt work.
- **OA-REG-019** An explicitly selected recorded-replay CLI profile applies its versioned fixed capacities without changing default limits; rendered high-volume replay retains finite track, alert, pair, work, frame, and presentation bounds, and capacity exhaustion remains a refusal.
- **OA-REG-020** The regional settings are persisted and bound by the run manifest digest.
- **OA-REG-021** The session's tracker input admits every ADS-B row with a valid position
  (OA-TRK-020, live mode). Only surface and obstacle categories without altitude stay out
  (OA-REG-011).
  - **Accuracy.** Each row's accuracy is carried from the adapter to the tracker. No fixed noise
    is used.
  - **Squawk.** A row's code reaches the tracker as its octal value (OA-ADSB-176) and never costs
    the row its position.
  - **Counts.** Each frame counts its low-quality confirmed tracks and its tentative tracks. The run
    summary gives the mean and peak of each.
- **OA-REG-022** Ground state expires and never wins a tie.
  - **Expiry.** ON_GROUND holds for under 15 s (`GROUND_EXPIRY_NS`) after the last ground report,
    then becomes GROUND_UNKNOWN. An airborne position clears it.
  - **Ties.** A ground report and a position report at the same source time give GROUND_UNKNOWN,
    in either stream order.
  - **Contradiction.** A ground report above 250 kt is GROUND_UNKNOWN, counted in
    `adsb_ground_contradicted`.
  - **Safety nets.** Conflict alert and MSAW exclude only ON_GROUND aircraft. A GROUND_UNKNOWN
    aircraft is evaluated.
- **OA-REG-023** An ADS-B row stamped more than 2 s after its receipt (`MAX_SOURCE_AHEAD_NS`) is
  refused and counted in `adsb_source_ahead_refused`. Text and SFDPS rows keep the stricter rule
  of no source time after receipt.
- **OA-REG-024** An anonymous (non-ICAO) address is tracked and never used to attach a flight by
  address. Each such lookup returns no flight and is counted in `anonymous_address_queries`.
- **OA-REG-025** The session carries each aircraft's code from the recording to the scope. A report
  without a code keeps the held one, aged from its own time; a newer code replaces it. The Full block
  shows it as `MODE A <code> AGE <n>s`; an aircraft never seen with a code shows no Mode A line.
- **OA-REG-026** A position event's optional `SQUAWK` group is four octal digits and round-trips
  exactly; any other text refuses the line as malformed.
- **OA-REG-027** A well-formed altitude outside -2,000 to 100,000 ft, in the text input, the
  recordings adapter or session staging, keeps the position with altitude and vertical rate absent
  and is counted; a malformed altitude is still a parse error. One bounds function serves all three.
- **OA-REG-028** Barometric evidence older than 600 s, the longest age any MSAW consumer accepts, is
  pruned each frame. When the table is still full, a new aircraft is counted in `baro_table_full`,
  its altitude age is unknown, and its event is kept.
- **OA-REG-029** Every SFDPS count of the adapter reaches the import aggregate and the import report;
  a test destructures both structures so a new count cannot be left out.
- **OA-REG-030** A gap over 60 s between receipt groups is a feed outage, counted per feed
  (`adsb_feed_outages`, `sfdps_feed_outages`); 60 s exactly is not. The first group after it is accepted,
  and every later group is judged against the group before it.
- **OA-REG-031** An import that drops any event at a cap, or leaves frames unprocessed, ends with
  `import_status INCOMPLETE` and the count in the report and manifest, writes `INCOMPLETE` (or
  `HOUR_INCOMPLETE`) in place of the completion marker, and exits 3.
- **OA-REG-032** Every importer counter is driven by the event it names; a counter no event can move
  is deleted rather than printed as zero.
- **OA-REG-033** Every refusal the adapter counts reaches the import aggregate and the report. A new
  aircraft met by a full quality cache is counted as `quality_cache_full` and still tracked, flagged
  low quality when its fields fail the bar.
- **OA-REG-034** Rows whose source time is after their receipt are counted per feed with the feed's
  share. A feed that loses more than half its rows this way makes the import `INCOMPLETE`.
- **OA-REG-035** The importers write `FEED <feed> DOWN 2` at a feed's last data before an outage and
  `FEED <feed> UP 2` where it resumes; the batch and window importers write the same rows. The runtime
  crosses a frame gap over 60 s only when every feed that has supplied data is down: tracks and the
  nets are withheld while it lasts, and tracks dropped across it are counted as
  `tracks_dropped_in_outage`. Any other gap over 60 s is refused.
- **OA-REG-036** Every tracker counter is published in the frame index (cumulative and as the frame's
  change), the compact report and the hour summary; a test names every field, so a new counter cannot
  go unpublished.
- **OA-REG-037** Aircraft the tracker refused for capacity, numerical failure or a non-finite
  covariance, and tentative tracks whose confirmation window expired, are counted per frame as
  distinct aircraft (or events, marked as such, when an event names none). Any count above zero shows
  `TRACKS NOT SHOWN <n>` and degrades conflict alert and MSAW for that frame as input missing.
- **OA-REG-038** Each frame, every live confirmed track without a row for the nets is counted as
  `live_without_row` and joins the count of OA-REG-037.
- **OA-REG-039** A track dropped at its coast limit is counted as `tracks_dropped`. One that was in an
  open conflict alert (suppressed included) or terrain alert is counted as `alerting_track_dropped`
  and shown as `ALERT TRACK LOST <callsign|address>` for 10 s.
- **OA-REG-040** The frame index and compact report carry the track feed state, the track, CA and
  MSAW product states, the withheld counts, source clock regressions, off-map alerts and the CA work
  and input shortfalls.

## Current alert presentation (oa-display)

- **OA-DSP-077** Bounded MSAW markers distinguish caution, warning and protection loss by shape and label, use the matching aircraft's current supplied position, and count off-map and unlocated alerts. Complete validation and list-budget checks precede mutation; a count header retains every alert category,
  and an off-map alert keeps the WARNING and CAUTION counts with `OFF n` (OA-DSP-093).
- **OA-DSP-078** Explicit scene and replay top insets preserve the default 104 pixel view, validate additional reserved header space before allocation, and clip map primitives to the resulting map viewport.

- **OA-DSP-079** The metering field compares exact supplied Unix-millisecond STA and ETA values using `STA - ETA`; the inclusive ±60,000 ms window is the only within-window classification.
- **OA-DSP-080** A paired value outside the window preserves the signed difference and distinguishes early (ETA before STA) from late (ETA after STA).
- **OA-DSP-081** Missing STA and ETA remain absent, including when both are missing; a later supplied schedule is compared against the current supplied ETA without substituting another meter point.
- **OA-DSP-082** Difference and aggregate-counter overflow are explicit; a counter overflow refuses the observation without changing any counter.
- **OA-DSP-083** A meter list refuses capacities above its fixed limit and refuses a push at capacity without changing prior rows; clearing permits reuse within the same allocation.
- **OA-DSP-084** Codes 7500, 7600 and 7700 draw `HIJK`, `RDOF` and `EMRG` in the alert colour at every
  block detail, including symbol only, and are counted in `emergency_tracks`. Two codes reported for
  one aircraft at the same time keep the highest emergency among them (7500, then 7700, then 7600),
  shown as `HIJK?`, `RDOF?` or `EMRG?`; a later single code ends the conflict.
- **OA-DSP-089** Banner rows are real conditions only, ordered unavailable, then degraded, then
  the rest. Area proximity and approach path, which this build does not provide, take no row while
  they have never reported and are named once on `NOT PROVIDED: AREA PROXIMITY, APPROACH PATH`; one
  that reports or is inhibited keeps its row.
- **OA-DSP-090** Doubt on an alert is drawn without widening it. A doubted MSAW marker has its outer ring
  dashed, with the same pixel bounds as a solid one; a doubted CA pair has a dashed connector between
  the aircraft, labelled `CA`. The first 64 doubted connectors of a frame are dashed.
- **OA-DSP-091** The CA list has one row per active pair, `<A>/<B>` (callsign, or the address), `?` for
  doubt, and `OFF MAP`, `NO POSITION` or `SUPPRESSED` when the pair is not drawn. Its heading is
  `CA <n>`, with `(+k NOT LISTED)` for rows that do not fit. Doubted pairs drawn solid past the dash
  cap are shown as `CA DOUBT NOT DASHED <n>` in the alert colour.
- **OA-DSP-092** The frame shows `DATA hh:mm:ss AGE n S`, the newest track update and its age, in the
  alert colour at and after the frozen limit, at the same instant as `PICTURE FROZEN`. No update, or
  one dated in the future, is never shown as fresh.
- **OA-DSP-093** An off-map MSAW alert keeps the WARNING and CAUTION counts in the heading and adds
  `OFF n`; `PARTIAL` is used only for alerts lost for another reason.
- **OA-DSP-094** In lost-surveillance mode the scope draws `SURVEILLANCE LOST` at three times the base
  text size, centred in the scope area; text that does not fit refuses the frame.
- **OA-DSP-095** The MSAW list, headed `LA <n>`, has one row per retained open alert: callsign or
  address, WARNING, CAUTION or LOST, `?` for doubt, and `OFF MAP` or `NO POSITION`. It lists alerts
  without a marker first, then by severity; rows that do not fit are counted as `(+k NOT LISTED)`.
- **OA-DSP-096** Status-strip notices that share a row are joined with ` | ` in the alert colour and
  fit within the profile's minimum width.
- **OA-DSP-097** Track-loss notices (`TRACKS NOT SHOWN`, `ALERT TRACK LOST`) have their own strip row
  below the notice row, so no notice shares a row with `NOT PROVIDED` or the data age. The strip
  reserves the top 280 rows.

## Controller interaction (oa-display)

- **OA-UI-001** Selection, intent queue, completion and presentation are pure functions over caller-supplied plain values.
- **OA-UI-002** Bound flight identity includes all GUFI network-order bytes, aircraft address, reporting centre and plan ID, compared in full.
- **OA-UI-003** Target-view operations refuse more than 4,096 rows before scanning.
- **OA-UI-004** Selection distinguishes absent, raw-track-only and full-flight-bound states.
- **OA-UI-005** Address selection requires exactly one current target row and the expected generation.
- **OA-UI-006** A raw-track-only selection is displayable but cannot enqueue a control intent.
- **OA-UI-007** Binding refuses absent, ambiguous or mismatched full identity claims.
- **OA-UI-008** Missing tracks, duplicate addresses, malformed reserved fields and stale views/generations have named refusals.
- **OA-UI-009** Clearing selection never erases or retargets pending intents.
- **OA-UI-010** Assigned and interim altitude set/clear requests are typed intents, separate from authoritative flight mutation.
- **OA-UI-011** Handoff offer, accept, take and cancel intents name stable unit identifiers.
- **OA-UI-012** The fixed 32-row SoA queue reports capacity without allocation, panic or silent drop.
- **OA-UI-013** Each intent retains full identity, generation, view/input sequences, supplied issue timestamp and original typed request.
- **OA-UI-014** Accepted input sequences increase strictly; retries and backwards sequences have explicit outcomes.
- **OA-UI-015** Dispatch preflight rechecks current address uniqueness, generation and full identity against a non-backwards view sequence.
- **OA-UI-016** Completion names the exact pending head sequence; a mismatch cannot remove it.
- **OA-UI-017** Address reuse, disappearance and selection changes never rebind a queued intent.
- **OA-UI-018** Selection/queue refusals and completion outcomes remain explicit and presentable.
- **OA-UI-019** Interaction status uses the existing display list with bounded text and explicit viewport/capacity refusal.
- **OA-UI-020** Display interaction does not mutate or depend on the flight subsystem; the regional bridge remains responsible for authoritative identity and authority validation.

## Experimental workstation core (oa-workstation)

These requirements describe only the recovered OpenATCA prototype grammar and its synthetic
state model. They make no claim about current ERAM/STARS command syntax, response text, or
operational procedure; see `docs/DEMO_FIDELITY.md` for the prototype scope.

- **OA-WS-001** The experimental parser accepts only the documented bounded prototype grammar;
  unknown commands, extra fields, malformed numbers and entries over 96 ASCII bytes are refused.
  Source test: `bounded_grammar_refuses_unknown_ambiguous_and_malformed_commands`.
- **OA-WS-002** Prototype altitude edits preserve assigned/interim distinction, enforce the
  current owning-sector check before shared flight-state mutation, and clear interim altitude
  with the existing nil form. These are OpenATCA model behaviors, not an ERAM procedure claim.
  Source test: `shared_altitude_edits_require_ownership_and_preserve_interim_distinction`.
- **OA-WS-003** Prototype point-out request/acknowledgment and handoff offer/accept/control are
  distinct operations with recipient/owner checks; the tests exercise only the `oa-flight`
  coordination contract and do not assert operational-system parity. Source test:
  `handoff_and_pointout_have_distinct_shared_state`.
- **OA-WS-004** Display range and per-position data-block preferences remain local to each
  position, while the prototype annotation and voice status use their shared coordination state.
  Position preference storage is fixed at 32 records. Source test:
  `position_preferences_are_separate_while_annotations_are_shared`.

## M5 — Minimum safe altitude warning (oa-msaw, tools/oa-msaw)

Build order step 7 of docs/M5_DESIGN.md. `oa-msaw` is a core crate; the shell lookups of terrain,
obstacles and charts cross as plain values. Every configured value is a development value, not an
FAA value.

- **OA-MSAW-001** A configuration out of range is refused with the name of the key; every table is
  allocated whole at the start and a capacity above its bound is refused.
- **OA-MSAW-002** Aircraft on the ground are excluded and counted.
- **OA-MSAW-003** A track with no altitude is counted, listed on that track (a gap of the aircraft) and
  counted toward the altitude-loss share of OA-MSAW-069; the other tracks are still evaluated.
- **OA-MSAW-004** A path point without terrain or obstacle coverage is counted and listed. The net
  reports degraded input (`InputMissing`) and evaluates the points with coverage.
- **OA-MSAW-005** Over the track budget the lowest predicted heights above the highest terrain of the track's own
  cell (a track with none given first; height plus the descent over the look-ahead, ties by address) are evaluated first, the rest are counted and listed, and the net reads degraded (`BudgetExceeded`) with the count; rows past the track
  capacity are counted the same way.
- **OA-MSAW-006** Synthetic Guam case: an approach descending early onto rising terrain alerts at
  caution and then at warning.
- **OA-MSAW-007** An inhibition of the net in force at the track's position and altitude hides the
  alert, is recorded against its id, shows the net as inhibited with the inhibition and its end time,
  and stops hiding at its end time; an inhibition of another net or band hides nothing.
- **OA-MSAW-008** Outside the corridors the floor is the higher of terrain plus the general clearance and
  obstacle top plus its clearance, the top raised by its vertical accuracy and the obstacle reached
  within its horizontal accuracy (OA-DOF-012); the chart altitude is no floor; no terrain or obstacle coverage gives no floor.
- **OA-MSAW-009** A final-approach corridor gives its floor only where the whole query circle is inside it:
  the higher of the surface and terrain or obstacle plus the approach clearance;
  elsewhere the normal floor applies.
- **OA-MSAW-010** An alert is a warning when the predicted violation is within the warning time, else a
  caution; a track already below its floor is a warning.
- **OA-MSAW-011** The net keeps one alert per track. A fully evaluated clear path ends the alert
  after hysteresis. If a path has missing floor coverage, the net keeps its open alert with a
  partial-coverage flag. Ending the run closes all open alerts.
- **OA-MSAW-012** An alert that does not fit the open table is logged at once and counted, and the net
  reads degraded.
- **OA-MSAW-013** What a full alert or skip log cannot hold is counted and the net reads degraded.
- **OA-MSAW-014** A cycle not after the previous one, or with floors that do not match the planned
  points, publishes the net unavailable.
- **OA-MSAW-015** Each track's path is sampled in a straight line from its velocity; a point's radius is
  the 95 % radius plus half the distance to the next point.
- **OA-MSAW-016** A point's floor is judged against the lowest predicted altitude over the span the point
  stands for, and the violation time lies inside that span.
- **OA-MSAW-017** The net report gives the reason of highest priority (budget, input) and the count
  of every shortfall of the cycle; rows told lost upstream degrade the next cycle.
- **OA-MSAW-018** An unknown vertical rate predicts level and is flagged.
- **OA-MSAW-019** A bad row is counted and listed; a 95 % radius is never shrunk: it is looked up as it is, an unusable one (NaN, negative) or one above 10 km takes 10 km (counted); one above 2 km is flagged `wide_uncertainty` on the track and its alerts and counted, and the net reads degraded when more than `wide_degrade_share` of the airborne tracks of a cycle are.
- **OA-MSAW-020** The altitude predicted at any time inside the look-ahead is finite for bounded inputs (Kani).
- **OA-MSAW-021** The floor is monotone in the terrain and the obstacle, so a higher floor never removes an alert (Kani).
- **OA-MSAW-022** The time of a predicted violation is clamped inside its span for bounded inputs (Kani).
- **OA-MSAW-023** A capacity above its bound is refused with the name of the key.
- **OA-MSAW-024** The same cycles give the same alerts.
- **OA-MSAW-042** In a final-approach corridor a normal approach does not alert and an early descent over
  a ridge does (by the surface, and by terrain plus the approach clearance alone); outside the corridor
  or straddling its edge the normal floor applies.
- **OA-MSAW-043** The corridor floor is never below terrain or obstacle plus the clearance the corridor hit carries (Kani).
- **OA-MSAW-044** No obstacle data is no coverage: the floor is unavailable and the net reads degraded. Rejected
  obstacle lines and out-of-date obstacle files also degrade it (OA-DOF-011, OA-DOF-013).
- **OA-MSAW-045** A track flagged with no altimeter setting is counted, listed, evaluated and the net
  reads degraded (`InputMissing`).
- **OA-MSAW-046** A point's radius grows with its prediction time by the velocity uncertainty.

### The tool (tools/oa-msaw)

- **OA-MSAW-031** The shared guard refuses sealed folders, links into them and a link swapped after the check.
- **OA-MSAW-039** In the retained resilience case, a temporary terrain gap during an active warning produces
  `InputMissing` degraded status, preserves the warning, and returns to `Running` after coverage recovers
  without reopening or replacing that warning. Current verification:
  `resilience_terrain_gap_during_active_warning_recovers_with_clean_control`
  (`crates/oa-msaw/tests/msaw.rs:1790-1854`).

- **OA-MSAW-053** A departure corridor and a runway corridor hold the whole-circle rule; a departure that climbs
  normally does not alert and one that levels off below terrain plus the departure clearance does; the chart
  does not apply in either.
- **OA-MSAW-054** The corridor grid index gives the answer of looking at every corridor.
- **OA-MSAW-057** The retained evaluator places a below-chart, above-alert-floor track in the in-memory
  `BelowMva` skip list, increments the below-MVA count, issues no violation, and leaves the net running; it
  does not classify a no-chart point as below-MVA, while a terrain-floor violation still alerts. Current
  verification: `below_the_chart_but_above_the_alert_floor_is_listed_and_counted_and_never_an_alert`
  (`crates/oa-msaw/tests/msaw.rs:1634-1675`).

- **OA-MSAW-058** The clearance above terrain outside the corridors is `gtm_clearance_ft` (a development value),
  or that of a `gtm_clearance` box or polygon file holding the point (the highest wins); corridors keep their own.
- **OA-MSAW-059** Within `airport_area_nm` of an airport with a CIFP approach, below `airport_area_ceiling_ft_agl`,
  the clearance above terrain and above obstacles is `airport_area_clearance_ft`, where the whole query circle is
  inside the area; never an inhibit; the lowest of overlapping areas applies and a `gtm_clearance` line overrides it
  for terrain.
- **OA-MSAW-060** An approach corridor is a capture box of constant half-width `approach_half_width_nm` from the
  threshold to the fix (5 NM when absent or farther); a track outside the box falls to the general rules; the
  departure corridor widens to 2 NM.
- **OA-MSAW-064** The prediction uses `terminal_lookahead_s` when the track starts inside an aligned
  approach capture box and outside a departure corridor. Otherwise it uses `look_ahead_s`. Both
  include the present position. When `warning_s` is at least `terminal_lookahead_s`, violations found
  on the shorter prediction are warnings.
- **OA-MSAW-065** A track whose latest barometric altitude is older than `stale_hold_s` is never planned for
  judging, is counted and listed as altitude stale on that track, and an alert open on it is held open as
  "protection lost: altitude stale" until the altitude returns or the track ends; the same for a missing altitude;
  an alert regained within the hysteresis continues its episode; the counts of tracks with protection lost and of
  those with an open alert are published whatever the share (Kani on the classification, the plan in a test). An
  unknown age is taken as fresh and counted.
- **OA-MSAW-067** A `gtm_clearance` area's clearance is a lower bound of the terrain floor inside a corridor too;
  the airport area's is not.
- **OA-MSAW-068** At any age above zero a track is judged at `min(alt, alt + vrate x age)` (a descent, never a
  climb); past `max_altitude_age_s` it is flagged stale-extrapolated on the alert and the track, and a rate that is
  not known is carried as a descent of 1,000 ft/min, flagged; an alert open on it is held open.
- **OA-MSAW-069** The net reads InputMissing when more than `altitude_loss_degrade_share` of a cycle's airborne
  tracks are not monitored for altitude.
- **OA-MSAW-070** In the runway strip and last 1 NM of a capture box, the floor is the highest of the
  approach surface less its allowance, terrain and obstacle top. A predicted touchdown requires
  an aligned track whose 95 % circle fits within the pavement plus 60 m. It requires a known
  nonpositive vertical rate, no rise over the last 10 s, and altitude with a current altimeter
  setting and without stale extrapolation or cold-temperature correction. At that point, the
  predicted altitude must be at or below the runway elevation interpolated between the thresholds.
  The net omits the touchdown and subsequent rollout points from floor checks and counts the
  rollout points, including those outside every runway strip.
- **OA-MSAW-075** An approach corridor's surface is its procedure's own path: the threshold crossing height over the
  threshold elevation rising at the lowest published vertical angle of the runway end, less `approach_allowance_ft`,
  at the circle's centre; where the CIFP gives neither, 3 degrees and 50 ft, and the runways so are counted. The
  angle is that of the final approach legs only (from the final approach fix, 2 to 6 degrees).
- **OA-MSAW-079** The approach capture box rules (the terminal look-ahead, the approach surface as a floor, the
  obstacle-under-surface filter) apply only to a track whose ground track is within `capture_heading_deg` of the box's
  inbound course; a runway strip holds a track within it of either direction of the runway. Any other track, a
  reciprocal or crossing one or one too slow to have a ground track, gets the general rules (the full look-ahead,
  terrain and obstacle floors). Where boxes overlap a track takes those it is aligned with. The alert records the
  ground track and the corridors that held its worst point.
- **OA-MSAW-080** Above `COLD_MAX_HEIGHT_FT` (5,000 ft above the station) the cold-temperature
  correction is the correction at that height: capped, never dropped. Such rows are counted in
  `cold_high`.
- **OA-MSAW-081** MSAW judges the lower of the last measured altitude and the tracker's predicted
  altitude, at the age of the last measurement. With no measurement, the altitude and its age are
  unknown.
- **OA-MSAW-082** A failed MSAW cycle latches the net unavailable for the session with reason
  `CycleFailed` and the error kind; it is never published as missing input.
- **OA-MSAW-083** Every refused METAR, every altimeter withheld as disagreeing, missing or
  uncheckable, and every report skipped by the cutoff, the receipt check or a missing altimeter is
  counted and published with the regional source evidence. Refused or disagreeing reports degrade a
  running MSAW (`AltimeterRefused`) with their count.
- **OA-MSAW-084** A METAR is used only from its receipt time on, never before it was received.

## Runway geometry and occupancy (oa-runway)

- **OA-RWY-001** An airport's local east-north plane is a tangent plane about its reference point with the WGS-84
  local scales and a curvature term. It is defined on the disc within 20 km of the origin, for an origin up to 80
  degrees of latitude; a point outside the disc, a non-finite point or an origin outside those limits gives no
  position. On the disc a point's distance from the origin differs from the geodesic distance by at most 1.5 m, the
  plane error bound: test `plane_error_against_geodesic_is_within_the_stated_bound`, 11 latitudes to 80 degrees, 72
  bearings, out to the edge (worst 1.05 m, at 80 degrees and 20 km). The distance between two points on the disc
  differs from the geodesic by at most twice the bound: test
  `plane_distance_between_two_points_against_geodesic_is_within_twice_the_bound`, 2,800 random pairs (worst 1.90 m).
  These are measured bounds on the cases tested, not proved ones.
- **OA-RWY-002** A runway is built from the published length, width, alignment, end coordinates, displaced-threshold
  coordinates and declared distances. It keeps each physical end and each landing threshold apart, and the rectangle is
  the one between the physical ends at the published width (tests on KMDW 04L/22R, displaced at both ends, and on KAUS
  18L/36R and KSFO 10L/28R, from the NASR 2026-10-29 values).
- **OA-RWY-003** Per OA-ASP-067, an end with a displacement and no NASR displaced coordinate takes its landing
  threshold from the CIFP record and is marked as such; with no CIFP threshold the runway is refused. Where NASR has
  no end coordinate, the CIFP threshold is taken as the physical end only when the published displacement is exactly
  zero; with an unknown displacement the runway is refused. An end with both a NASR displaced coordinate and a CIFP
  threshold is refused when they lie more than 30 m apart, because one of them is wrong and nothing here can tell which.
- **OA-RWY-004** A runway is refused, and counted under its own one of 16 reasons, when its width is missing, zero or
  over 500 ft, its length is missing, an end name is bad, a displacement is negative or not finite, a physical end or
  landing threshold is missing, a displaced coordinate has no displacement length to check it against, a coordinate is
  invalid or outside the plane, or the ends are under 1 m apart. Nothing is guessed.
- **OA-RWY-005** A runway is refused when the published length and the distance between the physical ends differ by
  more than 60 m, the published alignment and the azimuth between the ends by more than 2 degrees, a published
  displacement and the measured one by more than 30 m, or a threshold lies more than 15 m off the line between the
  ends or outside the runway (tests include a threshold past the far end, and one 25 m behind the near end).
- **OA-RWY-006** The occupancy regions are the rectangle, an approach area for each end measured outward from the
  landing threshold (1,500 m long, 100 m wider than the runway on each side) and a departure area beyond each physical
  end (1,000 m long, 50 m wider on each side). These dimensions are development values, not FAA values. The test
  `every_edge_of_every_region_at_the_interval_ends` probes each of the four edges of all five regions on the edge,
  inside, and outside by the margin and just past it, and the KMDW test checks the hand-worked interval ends.
- **OA-RWY-007** `occupies` reports whether a target touches the rectangle, either approach area or either departure
  area, with its position widened by its 95 % radius plus the 1.5 m plane error bound and a 1e-6 m rounding pad. A
  non-finite position or radius, negative radius, coordinate beyond 1e9 m, non-finite runway geometry,
  or inconsistent published and derived runway widths counts as occupying every region and is marked unknown.
  Every comparison is written so that a NaN reads as touching. Tests `unknown_position_or_radius_occupies_everything`,
  `a_runway_with_a_non_finite_number_never_clears_a_target`,
  `a_torn_finite_width_change_is_unknown_while_a_coherent_geometry_change_can_clear` and
  `real_coordinates_run_end_to_end_through_the_plane_and_the_test` (KMDW, from latitude and longitude).
- **OA-RWY-008** Raising the radius never removes a region from the result. Tested by a sweep of radii at six
  positions (`a_larger_radius_only_adds_occupancy`) and by OA-RWY-009.
- **OA-RWY-009** For finite radii 0 <= r1 <= r2, a target that occupies a region at r1 occupies it at r2,
  and the runway-axis coordinates do not depend on the radius. Tested, not proved: on 30,000 random runways at
  any heading, positions within 1e9 m and radii up to 1e9 m, through `occupies` itself
  (`a_larger_radius_never_clears_a_region_for_random_runways_positions_and_radii`).
- **OA-RWY-010** A non-finite, negative or beyond-1e9 m position or radius occupies every region and is marked
  unknown, and so does every position and radius on a runway with any non-finite number. Tested, not proved: at
  the edge values, and on 30,000 random runways with a position, a radius or one of the runway's 16 numbers set to
  NaN, infinity or beyond the limit
  (`a_position_radius_or_runway_that_is_not_known_occupies_every_region_for_random_runways`).
- **OA-RWY-011** For every runway of the kind `build_runway` makes and every finite radius of at least zero, a
  target whose coordinates in the runway axes lie inside the rectangle touches it. Tested, not proved: 1e-6 m
  inside the edges and on the edges themselves with a radius above zero
  (`a_target_inside_the_runway_rectangle_touches_it_at_every_radius`), and on 30,000 random runways
  (`a_target_inside_a_random_runway_rectangle_touches_it_at_every_radius`).
- **OA-RWY-012** For every runway of the kind `build_runway` makes (finite geometry within 1e9 m, axis components
  within [-1, 1]) and every position and radius, any `f64` bit pattern included, `occupies` returns without panic,
  and for a known position the coordinates in the runway axes are finite and under 1e10 m. Proved with Kani
  (`occupies_never_panics`). The proof checks panics and those assertions; it does not run a separate float-overflow
  check.
- **OA-RWY-013** The conversion from degrees to the local plane gives no position for a non-finite input, and any
  position it gives is finite, within 20 km on each axis and inside the extent's disc. Tested, not proved: on
  30,000 random origins and points, up to `f64::MAX`, NaN and infinity included
  (`a_point_in_the_local_plane_is_finite_and_inside_the_extent_or_refused_for_random_origins_and_points`).
- **OA-RWY-014** A final-monitor pair can be adapted from two distinct built runway geometries by extending each
  selected runway end's centerline by a bounded configured distance. The resulting midpoint NTZ requires inbound
  courses within 3 degrees, consistent-side geometry, adequate configured minimum separation, and a zone narrower
  than course separation. The centerline extension is an engineering geometry endpoint, not a published FAF or
  procedure fix. The 2,000 ft NTZ and 3,100 ft minimum-separation defaults are configurable profile values, not
  universal minima or facility authorization. Tested by `kord_parallel_pair_uses_public_runway_geometry`,
  `pair_uses_endpoints_and_midway_ntz_default`, and `close_parallel_finals_are_refused`.
- **OA-RWY-015** On a due prediction update, a track inside the configured NTZ and between the outer-fix and
  threshold limits is a warning; a predicted linear
  entry within the configured lookahead is a caution; a track remaining on its own course is clear. The default
  cadence is 1.2 s and default caution horizon is 10 s. These are this monitor's engineering policy. Tested by
  `on_course_clear`, `drift_caution_then_warning`, `configured_runtime_warning_reaches_frame_and_raster_consumer`,
  `configured_runtime_withholds_stale_and_unusable_prediction_alerts`, and the retained end-to-end
  tracker-to-final-monitor cadence cases `synthetic_1_2s_reports_track_a_blunder_from_caution_to_warning`,
  `jittered_4_8s_beam_reports_degrade_only_after_an_actual_over_limit_gap`, and
  `exact_4_8s_radial_reports_track_a_blunder_without_degradation` in
  `tools/oa-regional-session/tests/parallel_final.rs`.
- **OA-RWY-016** The parallel-final monitor evaluates tracker predictions against the
  no-transgression zone (NTZ).
  - **Input.** Bounded tracker-prediction columns, validated as a complete set before any output
    changes. Alerts are identified by runway end and track.
  - **Projection.** Positions are projected into the airport plane. True east/north velocity goes
    through the projection's pointwise differential before it is resolved along the runway axis.
  - **Limits.** The monitor accepts at most:
    - 256 rows;
    - a course length of 1–40 km;
    - an NTZ half-width of 3,048 m (positive);
    - positions within the 20 km frame;
    - a speed of 4,088 kt (the reported-speed envelope);
    - an R95, and the adaptation's maximum R95, finite and from 0 to 20 km;
    - a lookahead of 60 s.
  - **Refusal is atomic.** Invalid input, work over a cap, or too little output capacity is refused,
    and monitor state and outputs are unchanged.
  - **Bounded work.** A due call makes four linear passes and allocates nothing. Output capacity is
    checked first. One row makes at most one alert. Entry times are range-checked and never
    saturate.
  - **Blunder.** A 30° inward blunder that reaches the NTZ within the prediction horizon is
    cautioned.
  - **Tests.**
    - The tests tagged with this ID in `oa-runway`.
    - Three integration cases in `tools/oa-regional-session/tests/parallel_final.rs`, which feed
      tracker output into the monitor.
- **OA-RWY-017** A prediction report at least 4.8 s old sets the degraded output flag; the 4.8 s value is a
  development threshold, not a statement of facility adaptation. Tested by `stale_prediction_sets_degraded` and
  `configured_runtime_clears_stale_warning_and_recovers_on_fresh_source`, and the 4.8 s integration
  cases `jittered_4_8s_beam_reports_degrade_only_after_an_actual_over_limit_gap` and
  `exact_4_8s_radial_reports_track_a_blunder_without_degradation` in
  `tools/oa-regional-session/tests/parallel_final.rs`.
- **OA-RWY-018** A parallel-final pair below its configured minimum separation is refused before evaluation.
  Tested by `close_parallel_finals_are_refused`.
- **OA-RWY-019** A track beyond either longitudinal end of the final-monitor segment is not warned for NTZ overlap,
  and a predicted entry that occurs only after passing the threshold end is not cautioned. Tested by
  `warning_is_limited_to_the_final_segment_endpoints` and `predicted_zone_entry_beyond_final_endpoint_is_clear`.
- **OA-RWY-020** The ARV core evaluates caller-supplied predicted track positions against the assigned runway and
  candidate runway/taxiway centerlines, using a configured lateral tolerance and heading tolerance within 5 NM of
  each candidate threshold. A match to the assigned runway is clear; an aligned match to another parallel runway or
  taxiway is reported distinctly. A latched alert clears only when the caller supplies an authenticated go-around
  event. The core neither authenticates that event nor claims an operational controller warning. Tested by
  `assigned_runway_match_is_clear_and_keeps_full_identity`, `parallel_runway_and_taxiway_mismatches_alert`,
  `only_authenticated_go_around_clears_latched_alert` and
  `threshold_range_and_heading_tolerances_bound_candidate_matches`.
- **OA-RWY-021** ARV consumes complete bounded structure-of-arrays inputs for at most 256 unique full flight
  identities and 512 candidate paths with strictly increasing path IDs. It refuses missing assignments, malformed
  columns and invalid geometry before output mutation, and preserves all 36 bytes of identity in output. A checked
  conservative work bound counts flight/path comparisons, identity validation, path ordering and assignment search;
  calls over 200,000 work units are refused atomically. Tested by `assigned_runway_match_is_clear_and_keeps_full_identity`,
  `invalid_late_row_and_duplicate_identity_leave_output_unchanged`,
  `malformed_and_over_capacity_inputs_refuse_before_mutation`,
  `maximum_capacities_fit_checked_work_budget` and `candidate_path_ids_must_be_strictly_increasing`.

## Raw scope replay restart witness (oa-scope-replay)

- **OA-SCP-200** Raw-only scope replay writes and verifies a restart witness.
  - **The witness binds:**
    - the adaptation and clip bytes;
    - the declared receipt basis;
    - the effective settings;
    - the frame count;
    - each frame's index, time (ns) and pixel hash.
  - **Limits.** At most 1,000,000 bytes and 10,000 frames. Unknown fields, partial lists and wrong
    times are refused.
  - **Verification.**
    - The checksum and metadata are checked before any output is created.
    - Each recomputed frame is compared before it is published.
    - A mismatch stops publication. Earlier matching frames may already exist, and the error says
      so.
    - A successful restart reproduces the same hashes.
  - **Loss.** A lossy replay cannot write or pass a witness, even with `--allow-loss`.
  - **Writing.** Nothing is overwritten.
    - A recovery copy is synced under an exclusive partial name. Then a distinct final file is
      created exclusively and synced.
    - Both files remain after success.
    - An interrupted final file is refused by strict verification; the complete partial can be
      selected instead.
  - **Limits.**
    - SHA-256 gives integrity, not authentication.
    - Replay restarts from the beginning, with no process state, supervision or failover.
    - The sealed-data guard has no hard-link exception.

## OpenATCA Core (offline surveillance replay)

- **OA-CORE-001** Replaying a recorded ADS-B clip uses measurement time, preserves tracker row times
  and coasting flags, and produces the same update stream for the same clip and settings.
- **OA-CORE-002** A clip above the configured byte or report-count limit is refused. A truncated
  frame counts as damaged while earlier complete frames remain available for replay.
- **OA-CORE-003** Output rows refused by the configured replay buffer are counted in cumulative
  frame health, and each frame returns at most the configured number of rows.
- **OA-CORE-004** Offline replay takes its tracker cadence settings from the measured report
  intervals when available, using the same configuration logic as scope replay.

## Provisional OpenATCA Core bindings

- **OA-FFI-001** The experimental C ABI exports the version query, WGS-84 geodesic/rhumb/separation and
  polygon operations, source-defined scalar math helpers, one-shot SHA-256, bounded status-message copy,
  and bounded one-shot XML, JSON, and CSV operations over existing `oa-*` APIs. Text parser errors retain
  their typed kind and source position; count queries and short capacities do not write output arrays. Message
  queries report the NUL-inclusive required size and never partially overwrite the destination. Fixed-width status/error shapes, argument
  locations (including the raw `location` field when `location_kind` is none), and all-or-nothing scalar outputs match the hand-written header; pointer validity, alignment,
  extent and non-overlap are documented caller preconditions, never arbitrary-address validation claims.
- **OA-FFI-002** Rust, C and pure-Python `ctypes` source tests consume the same committed synthetic
  geodesic, rhumb, polygon, scalar-math, SHA-256, XML, JSON, and CSV vectors. Importing Python loads no library; native loading
  requires an explicit absolute path. The ABI remains Preview and unvalidated until independent review and
  cross-platform gates pass.
- **OA-FFI-003** The C and Python L0 source runners cover every exported L0 operation family against the
  shared committed vectors, including polygon handle lifetime operations, bounded one-shot hashing, and the
  text parser capacity/error contract. Source
  runner presence does not establish that a native build or run succeeded; the coordinator records those gates.
- **OA-FFI-005** The GRIB2 Preview C and Python bindings delegate to the existing `oa-grib2` decoder,
  accept one complete message under its existing edition/template, byte, field, point, and work limits,
  preserve typed source metadata and bitmap missing values, and use caller-owned fixed-layout outputs with
  capacity-query/fill behavior. Shared Rust/C/ctypes synthetic vectors cover valid bitmap decode, truncation,
  unsupported packing, and capacity atomicity. The binding does not establish GRIB2 freshness, weather
  coverage, or operational consumer behavior; HZ-WEATHER-001 remains a consumer hazard.

## OpenATCA Core conformance vectors (`oacv`)

- **OA-VEC-001** Every checked-in vector is a synthetic, spec-derived case with explicit CC0-1.0
  provenance; the corpus is separate from product crates and contains no FAA/SWIM or operational
  data. The current 18-case corpus includes two SHA-256 known answers; WGS-84 geodesic inverse,
  direct and rhumb inverse positives and typed refusals; and selected ASTERIX CAT021 Ed 2.4/2.7,
  CAT048 Ed 1.32 and CAT062 Ed 1.21 decode projections with typed refusal cases. This is a partial,
  synthetic corpus, not complete module coverage.
- **OA-VEC-002** The standalone Rust loader enforces the versioned schema, exact fields, duplicate
  key rejection, safe relative paths, bounded reads/JSON/work, case and member SHA-256/size
  bindings, symlink refusal, and exact closed file inventory for the immutable checked-in corpus.
  It is not a defense against concurrent hostile filesystem mutation. Every refusal stops
  validation; no malformed or unlisted case is skipped.
- **OA-VEC-003** The Rust checker executes two SHA-256 known answers, selected WGS-84 geodesic
  inverse/direct and rhumb inverse cases, and selected ASTERIX CAT021 Ed 2.4/2.7, CAT048 Ed 1.32 and
  CAT062 Ed 1.21 decode projections. It checks typed geodesy and ASTERIX refusals, named geodesy
  decimal references with stated tolerances/units, and only the ASTERIX fields named by each
  projection. Direct coverage is limited to zero distance; ASTERIX and other module coverage is
  partial. This profile makes no C/Python parity, complete module coverage, conformance, or Stable
  claim.

- **OA-VEC-004** CI tests and runs the standalone checker offline with `--locked` on the x86-64 and
  aarch64 jobs already in the workflow, against the committed corpus and checked-in standalone
  path lockfile; no lockfile is generated by a clean-checkout gate. It adds no external crypto,
  JSON, or geodesy dependency and does not copy the checker into a product crate.
## I1/I2 — Read-only Tech Ops evidence core (oa-techops)

This core is a pure bounded comparator for normalized status evidence. It does not collect live
telemetry, authenticate reporters, expose a GUI or control interface, run PVER stimuli, create
certification records, or certify service. Identities and limits are compared as caller-supplied
claims; a match is explicitly unverified.

- **OA-TECHOPS-001** The expected processor inventory is bounded and duplicate expected identities
  are refused. Every expected processor has a result, including absent processors; unexpected
  report identities are counted separately and never added to the expected denominator. Epoch
  history is an explicit input: absent history is `INCOMPLETE`, and a regressed epoch is named as a
  mismatch.
- **OA-TECHOPS-002** Each expected processor and performance window supplies an independent
  half-open sequence interval. The evaluator reports expected, unique, missing and duplicate
  sequence counts, plus out-of-order sequence/time, outside-window, stale, future and telemetry-loss
  findings. It does not infer an expected population from received rows.
- **OA-TECHOPS-003** Source, epoch, clock domain, release-manifest, firmware, running-image, loaded
  adaptation and on-disk adaptation claims are compared exactly. A mismatch remains named and
  counted. Even complete equality yields `ClaimsMatchUnverified`, never `PASS`, because this core
  has no authenticated evidence or profile authority.
- **OA-TECHOPS-004** A metric window retains its profile/metric/processor/epoch/clock identity,
  expected sample denominator, received/unique/missing counts, freshness and loss findings, observed
  maximum and caller limit. Missing or invalid evidence prevents a complete result; a complete
  reported exceedance is labeled unverified.
- **OA-TECHOPS-005** Inventory, report-row, metric-row and per-window sequence caps are checked
  before scanning or bitmap initialization. Invalid time/window contracts, duplicate expected IDs,
  over-capacity inputs and arithmetic overflow return explicit refusal errors without partial PASS.
- **OA-TECHOPS-006** UTC/GPS conversion uses the IERS positive-leap history, represents the
  2016-12-31 leap second distinctly, and refuses invalid leap labels. Daily clock comparison takes
  processor UTC samples, GPS-derived reference samples, the UTC day and alarm limit as explicit
  inputs; it reports missing, duplicate, unexpected, unavailable and invalid evidence and never
  reads a host clock or treats missing reference data as zero offset. Caller-supplied reference age
  is checked against an explicit freshness bound. `parse_ubx_nav_timegps` accepts one bounded
  UBX-NAV-TIMEGPS frame, verifies checksum and validity fields, checks the reported leap value
  against the pinned IERS table, and returns a GPS reference for the same comparison API; it does
  not authenticate the receiver or prove live source provenance. Conversion refuses beyond the
  published leap table's confirmed horizon. Results remain unverified claims about supplied sources.

## L23 I2 — Monitor/control model (oa-techops)

This bounded model consumes plain values prepared by adapters. It does not collect telemetry,
authenticate users or reports, persist an audit log, render a display, or connect to an RMM service.
The L13 role registry is not yet landed; roles below are plain caller-supplied categories only.

- **OA-L23-001** A bounded service/processor snapshot uses `(kind, parent_service_id, resource_id)`
  as the complete identity and preserves each resource's parent,
  service, reported state, reason, timestamp and clock domain. Fresh values retain `Up`, `Degraded`,
  `Down` or `Unknown`; stale, future or incomparable timestamps become `Unknown` with an explicit
  stale/clock reason and are never converted to `Down`. A view reports bounded total, unknown and
  degraded counts. `inventory_resource_inputs` converts an actual `assess_inventory` result into
  these values, preserving the service evaluation time and each processor's newest valid sample
  time in the assessment clock domain; missing or incomparable times remain Unknown. Numeric IDs
  may be shared across resource kinds, while a duplicate full identity is refused before output is
  written. Absence is Unknown.
  The `oa-safety::NetStatus` shell adapter is not integrated because the regional-session →
  oa-techops F1 link is still pending; this crate does not claim that safety-net wiring is complete.
- **OA-L23-002** Alarm instances bind the full resource identity `(kind, parent_service_id,
  resource_id)` and preserve severity, raise time, clear time and acknowledgement time
  in one explicit caller-supplied monotonic clock domain. A repeated active observation for the same
  instance does not raise it again; clear is idempotent, and a cleared instance cannot be re-raised.
  Operate and Configure categories may acknowledge an active alarm instance once. Clear before
  raise, clear before acknowledgement, acknowledgement before raise, or a clock-domain mismatch
  is refused without changing the alarm record.
- **OA-L23-003** The plain role enum is `Monitor`, `Operate`, or `Configure`: all three can view,
  Operate and Configure can acknowledge, and only Configure can validate threshold changes.
  Threshold configuration is bounded to p99 latency limits from 1 ms through 60 s and tracks-per-scan
  limits from 1 through 1,000,000. A plain event-intent value can be produced for adapter-side audit
  wiring; it is not authenticated or durable evidence.
- **OA-L23-004** A B3 latency claim retains caller-supplied p50, p95, p99, maximum, tracks per scan,
  sample time and clock domain. The model rejects unordered percentiles, stale or incomparable
  samples, and claims exceeding configured p99 or tracks-per-scan limits. Claims remain unverified;
  no latency, track count, clock, or authority is synthesized.
- **OA-L23-005** Resource and alarm input/output state are fixed-capacity and refuse excess work
  before partial status. The respective caps are 256 resources and 256 alarm instances. No display or
  Remote Maintenance Monitoring integration is implemented; RMM remains UNMET.

## H2 normalized migration-shadow event comparison (oa-migration-shadow)

- **OA-MIG-401** The shadow comparator compares two normalized event streams.
  - **Event families:** handoffs, point-outs, sector assignments, flight-data amendments and
    alerts.
  - **Binding.** Both streams must name the same function, scope and half-open UTC window. Each
    stream states its per-family coverage and its source-epoch hash.
  - **Keys and clocks.**
    - Events are paired by stable business keys that the caller supplies. Each side keeps its own
      source row identities.
    - Source-event time and observed/receive time are kept apart.
  - **Policy.** `M4-H2-EXACT-1`: a 0 ns time margin and exact values.
  - **Fields.** `FIELD_PROJECTION_VERSION` 1 requires every field the family defines on each
    pair. A field stated as absent is different from one omitted. An omitted field is
    unobservable, even when both sides omit it.
  - **Reported explicitly, never dropped:**
    - a missing, invalid or ambiguous key;
    - a missing time;
    - an invalid or unsupported record;
    - a row outside the window;
    - a duplicate key;
    - out-of-order events;
    - an unknown or absent field;
    - a mismatch;
    - a one-sided record;
    - a family with no events.
  - **An empty family** is not evidence that the systems agreed.
  - **Capacity.** Output capacity and the record and field caps are checked before any work.
- **OA-MIG-402** The comparator makes no claim it cannot support.
  - **Not claimed.** It does not generate an ERAM reference or infer controller intent. SFDPS
    replay is not treated as independent ground truth.
  - **Missing data.** Missing legacy alert observations are unobservable, never agreement.
  - **Defaults.** Only an exact pair is equivalent. Every mismatch or unobservable result is
    unresolved, and blocks.
  - **Review.** A `better` or `worse` judgment must bind:
    - the exact pair and its source identities;
    - both source-epoch SHA-256 values;
    - the policy, function, scope and window;
    - a recognised reviewer role;
    - the SHA-256 of an evidence artifact, which the evidence-package verifier resolves.

    A review cannot clear incomplete coverage or out-of-order streams.
- **OA-MIG-403** The SFDPS source-facts adapter (development only) reads one decoded `oa_fixm::Events`
  row with its replay row identity.
  - **What it keeps:** message time and receive time separately; the parser's absent, present and
    malformed states; and typed handoff, controlling-unit and flight-data values.
  - **Refusals and limits.** A missing mandatory column is refused. The adapter invents no
    cross-side ordinal.
  - **No claims** about controller intent, sector truth, point-outs, legacy alerts or amendment
    deltas.
- **OA-MIG-404** The SFDPS-to-M4 projection (development only, fixed capacity) maps validated row
  facts to comparator events.
  - **Handoffs.** Explicit SFDPS handoff event codes map to handoff phases. A cross-side key is valid
    only when an independent caller supplies it.
  - **Snapshots.** `controllingUnit` and flight-data records stay source snapshots: event state
    unknown and no event key. They are not sector reassignments or amendment deltas.
  - **Values.** A value with no lossless normalized form is shown as unknown or unsupported, never
    truncated.
  - **Not made up.** Point-out and alert records are never synthesized.
- **OA-MIG-405** The candidate projection (development only, fixed capacity) exports `oa-flight`
  sector, handoff, plan-view, altitude and identity snapshots.
  - **Clocks.** Each field carries its source and availability clocks, taken from its stored stamps.
  - **Identity.** It keeps the caller's side-local source identity. It never derives a cross-side
    key or event ordinal.
  - **Snapshots.** Event state is `Unknown` and there is no key. They are not controller actions, and
    they cannot be matched until a versioned snapshot policy exists.
  - **Not modelled.** Fields `oa-flight` does not hold, route among them, are counted as not
    modelled.
  - **Refusal.** Malformed clocks, invalid view counts and short buffers fail before any output.
- **OA-MIG-406** The regional-session alert adapter projects OpenATCA conflict and MSAW alert
  episodes.
  - **What the caller supplies:** the source identity, an optional external business key, the
    episode time, and an observed/availability clock. No key or availability is ever derived from
    row order, pair identity or cycle time.
  - **Kept:** alert kind and open/closed state.
  - **Unsupported, and stated as such:** acknowledgement, suppression, and a shared reason
    taxonomy.
  - **Missing data.**
    - A missing observed time stays `None`.
    - Missing SFDPS legacy-alert coverage is `Coverage::Missing`, never empty or agreement.
  - **Refusal.** Invalid keys or clocks, or too little output capacity, refuse before writing.
  - **No promotion.** A snapshot never becomes an action event.
- **OA-MIG-408** `M4-H2-SFDPS-PUBLISHED-STATE-V1` checks that the candidate's `oa-flight` state after
  an SFDPS row matches what that row stated.
  - **Matching.** By GUFI. The source row locator is kept as provenance only.
  - **Times.** Source time, recorder receive time and the candidate's model stamp are reported
    separately.
  - **Fields.** Each field gets its own outcome:
    - `controllingUnit`, compared as unit and sector bytes;
    - flight status and plan;
    - identity;
    - supported altitudes;
    - route omission.
  - **Outcomes.**
    - Exact values are equivalent.
    - A difference stays unresolved unless pair-bound review evidence resolves it.
    - None of these is agreement: an absent, malformed or unsupported value; missing identity; an
      unavailable candidate; a future-stamped value; a value not modelled.
  - **Limits.**
    - This checks that the same input propagates. It is not an oracle for controller decisions or
      legacy correctness.
    - The zero-value margins are engineering screening limits, not FAA acceptance thresholds.

## H2 sector and flight-data development comparison profiles

- **OA-MIG-409** `M4-H2-G3-OCCUPANCY-TRANSFER-V1` compares each SFDPS `controllingUnit` with the
  owner that an empirical occupancy model predicts.
  - **Model.** Trained only on 2026-11-15, evaluated only on 2026-11-19, then frozen.
    - Its identity binds the SHA-256 of the artifact, the training trace, the policy and the
      binary, plus the source revision, to independently verified receipts.
    - Cells are 0.05° by 2,000 ft. Each needs at least three distinct GUFIs and two time bins.
    - No coverage mask, smoothing or extrapolation is used.
  - **Each row needs:**
    - its GUFI;
    - the candidate's address association;
    - candidate state at the SFDPS receive time;
    - source and availability clocks;
    - a valid position and altitude;
    - a known owner.
  - **Dispositions.** Every row gets exactly one, and the counts reconcile to all rows:
    - match or mismatch;
    - contested;
    - unknown support;
    - no training cell;
    - unavailable output;
    - identity mismatch;
    - invalid or future time;
    - stale position;
    - invalid position or altitude;
    - missing altitude;
    - unknown owner.
  - **Limits.** This is a held-out occupancy proxy, not sector geometry, controller intent or
    boundary accuracy. The OA-MIG-408 byte comparison is separate and is never sector evidence.
- **OA-MIG-410** Flight-data values are compared only as same-input row facts against the
  candidate's state after that row: a propagation diagnostic, not an amendment event. With no
  independent amendment key and no legacy alert feed, those families stay unobservable. Snapshots,
  omitted rows and zero-difference counts never become agreement.
- **OA-MIG-412** `M4-H2-G3-OCCUPANCY-TRANSFER-V2` compares each SFDPS row with the latest candidate
  track state already emitted at or before the row's receive time.
  - **Age.** The state may be at most 1 s old.
  - **No look-ahead.** Candidate source and availability times must not exceed the query time. The
    comparison runs before any later tick. Future states are non-comparable dispositions. Nothing
    is predicted.
  - **Disposition.** Every row gets one, in reconciled denominators.
  - **Limits.** A causal occupancy proxy, not boundary truth or controller intent.
- **OA-MIG-413** The full-day comparison uses only fields in the runtime's `SharedFlightView`.
  Fields not in it, requested altitude and route among them, are `CandidateNotModeled`. An
  assigned-at-fix value is not compared when the view lacks the fix. Hidden table state is never
  read, and snapshots never become events.
- **OA-MIG-415** The OAF segment adapter streams a day of recordings in receipt order, one event at
  a time.
  - **Input.** Explicit ordered segments, with per-segment and total byte and frame limits. Each
    frame is validated before it is used.
  - **Order.** Frames merge by recorded receive time, with a declared tie-break on source and
    sequence.
  - **Coverage.** Per-source hashes and counts are kept. Frame activity is reported separately from
    message coverage. Frames before or after the half-open window are counted and skipped without
    decoding.
  - **Refusal.** Malformed, non-monotone, incomplete or over-capacity input is refused. A complete
    stream is never claimed for it.
  - **Tests.** The unit tests in `tools/oa-regional-session/src/recordings_stream.rs`.
- **OA-MIG-416** `M4-H2-AMENDMENT-PROPAGATION-V1` follows changes between consecutive SFDPS rows of
  one GUFI. It compares each with the candidate's state after the row.
  - **Nine fields:**
    - flight status;
    - flight-plan ID;
    - callsign;
    - departure;
    - arrival;
    - assigned altitude;
    - interim altitude;
    - requested altitude;
    - route.
  - **Outcomes.** Present, absent, malformed, unsupported, identity, clock and
    candidate-availability outcomes are each reconciled. A difference stays unresolved without
    pair-bound review. Absent or unavailable is never agreement.
  - **Limits.** Measures same-input propagation only. It is not a controller decision, it infers no
    missing events, and it is not an ERAM correctness oracle.
  - **Tests.** The unit tests in `tools/oa-regional-session/src/migration_amendment.rs`.

## M7 per-input quarantine (`oa-quarantine`)

- **OA-QUAR-001** Flight-data, surveillance, and adaptation items carry a source-class partition,
  nonzero source-instance and item identity, and explicit typed refusal-reason bits. Queue identity
  and caller-supplied claims are not authenticated. Each source class has an independent queue so
  one full partition cannot consume another class's capacity.
- **OA-QUAR-002** Each source partition holds at most 128 metadata events. Every reason bit is
  counted, a queued event remains until explicit acknowledgement, and a full partition returns a
  visible `ManualHandlingRequired` event while incrementing its queue-full counter. This queue
  holds no raw source payload; the shell must retain and retrieve the original item by its stable
  identity. It does not itself guarantee durable operator handling or end-to-end fault isolation.
- **OA-QUAR-003** The core never mutates accepted flight, surveillance, or adaptation state. A
  caller may apply an item's state change only after an `Accepted` disposition; a refusal yields
  queued or direct manual handling. Synthetic LA-2014-shaped altitude-block/route and NATS-2023-
  shaped duplicate-waypoint cases exercise the boundary, but are not exact reproductions of either
  historical input or outage.
- **OA-QUAR-004** Every outcome carries a caller-supplied monotonic clock domain, start/completion
  timestamps, elapsed-time limit, work count, and work limit. Clock regression, invalid limits,
  counter overflow, unknown reasons, and invalid identities are explicit errors. Exceeding the
  declared work or elapsed-time limit adds a named refusal reason and is counted; this pure core
  does not measure wall time or verify the caller's work accounting.

## Migration swap-unit lifecycle (`oa-migration`; H1)

- **OA-MIG-101** The migration lifecycle evaluator advances a function from one shadow-to-primary
  rung (S0–S5) to the next only on bound evidence and named authority.
  - **Binding.** Every swap unit, evidence item, dependency receipt, approval and audit event is
    bound to the exact function, scope, window, policy version and source-epoch digest.
  - **Evidence.**
    - Metric evidence has its own observation interval, so earlier S0/S1 observations can qualify
      an S2 window.
    - A sample count can never exceed its denominator.
    - From S2 to S5, evidence also binds the originating unit, the stage's actual activation and,
      when continued, the exact prior-unit receipt.
    - An evidence interval cannot start before activation or run past the originating window.
  - **Windows.**
    - S0→S1 may be prepared before its window. S2–S5 activate only within the declared half-open
      window.
    - S3 and S4 need unit windows of at least 48 hours and 7 days, and evidence of that length to
      leave them.
    - Longer exposure uses a new window plus a receipt from the successful prior transition.
  - **Advancing.** Only adjacent rungs. Missing, stale, out-of-scope, failed or over-cap evidence,
    or missing or rejected authority, refuses without advancing.
  - **Authority.**
    - Promotion needs distinct facility-supervisor and independent-assessor principals.
    - S5 also needs a separate facility-retirement authority, and never happens on a timer alone.
  - **Rollback.** Each transition policy declares its rollback triggers (blocking differences,
    controller requests, health faults), the permitted roles and a response-time target.
  - **Limits.**
    - The caller supplies the evaluation time and keeps the audit events.
    - Handles identify external records but prove neither their content nor a principal.
    - The evaluator never connects to a live system, never selects an output, and never claims
      that an output switched.

## Migration output selector (H1, H5)

- **OA-MIG-201** `oa-migration-switch` is a zero-dependency, recorded/synthetic-only core. Its swap
  unit is the exact function/scope/half-open-window tuple plus bound policy/source-epoch digests;
  it has no network, file, clock, or live-system interface.
- **OA-MIG-202** The state mirror accepts only bounded, sorted, unique snapshots whose unit, policy,
  side, source epoch, state version, sequence, time basis, family coverage and health validate.
  Partial, missing, unsupported, unknown, stale, duplicate, out-of-order, or gapped evidence refuses.
- **OA-MIG-203** Reconciliation compares sorted full 32-byte business keys and each declared
  consumer projection for tracks, flight data, handoffs and alerts, including active,
  acknowledged and suppressed alert state. Each row's field-presence mask must match the
  schema-bound policy mask and its canonical projection digest must be present. Side-local source
  identities are retained as provenance and are not cross-side matching keys. This compares only
  the declared operational projection; it does not claim identical internal filters or algorithms.
- **OA-MIG-204** A readiness token binds the exact unit/policy, both source epochs, state versions
  and sequences. An accepted opaque M1 S1 Advisory → S2 Window result creates one reusable window
  grant bound to the same unit, policy/source digests and evidence/approval handles. Every candidate
  re-entry requires a new replay-checked M2 intent bound to a current readiness generation; the M1
  lifecycle transition is not repeated for each switch. Rollback requires a
  fresh legacy mirror and typed, role-allowed rollback event with an explicit current legacy-health
  and source-availability observation bound to the mirrored epoch/version/sequence. These supplied
  observations are not authenticated by the core and do not certify live source health; no caller
  Boolean or count alone certifies readiness.
- **OA-MIG-206** `authorize_window` consumes `oa-migration::TransitionResult` directly and refuses a
  refusal, wrong stage edge, wrong unit/window, policy/source/evidence mismatch, or invalid declared
  principal identifiers. A distinct opaque M2 `PromotionIntent` is created for each re-entry from
  the current readiness token, increasing action sequence, event key, and the same supervisor ID
  bound by the M1 grant; role must be allowed by M2 policy. Selection rechecks the exact grant,
  readiness epochs/versions/sequences, policy handles, intent sequence and time. The trace records
  the M2 intent event key/action sequence and the reused M1 window sequence separately.
- **OA-MIG-207** Caller-built M2 promotion receipts are removed. Synthetic regressions exercise
  wrong-window/policy/source M1 results, refused M1 results, wrong or mismatched M2 intents, stale
  readiness epochs, replay after rollback, and the compile-time opacity of M1 `TransitionResult`.
  Numeric principal IDs and external record handles are declared inputs, not cryptographic
  authentication; neither layer proves live approval, evidence contents, or operational authority.
- **OA-MIG-205** The trace records deterministic decision timestamps and selected-output transitions.
  The endpoint class binds the terminal/en-route update interval and the model records consumer
  route identity and sequence/timing observations. Each promotion trace record preserves the M2
  intent sequence/event key and M1 window-grant sequence independently; rollback records have no
  M1 grant sequence, and rollback event keys cannot be reused within one selector. Promotion
  reserves the final trace slot for immediate rollback; once the fixed trace is exhausted, further
  promotion refuses. These are
  recorded inputs; the core does not route payload bytes or prove a downstream system received
  them. This does not prove availability, controller authorization, or operational cutover. H5
  continuity requires separate measured drill evidence from source-backed consumer observations.

- **OA-MIG-208** Before each candidate selection or rollback, the selector appends one bounded plain
  coordination record for every configured interfaced facility, binding the recipient, unit,
  output sequence, transition time, source/destination and reason. The records are appended before
  the selected output changes. Promotion refuses unless capacity remains for both its own records
  and the immediate rollback records for every recipient; coordination-capacity refusal leaves the
  selected output and trace unchanged. This core only produces local records: it does not send
  messages, contact facilities, or prove acknowledgement. Facility IDs are nonzero, unique and
  bounded at selector construction; an empty set means no interfaced facility was configured for
  that unit.

## Migration safety evidence package

- **OA-MIG-602** The generated package carries source hazard IDs and mitigations, shadow rows with
  every non-equivalent outcome and its review classification/reference, shadow/live exposure,
  quarantine/rollback events, and reported H5 flip/rollback drill metrics. Review must bind the
  exact comparison, source identities, policy, function, scope, window, source epochs, reviewer
  role and evidence hash; unresolved, worse, pending or unverified references block completeness.
  Fewer than 100 drills reported as recorded-traffic drills with a hash-verified artifact remain
  explicit; the label and claim that the artifact represents a performed drill are not authenticated
  by this tool. Unassessed ICD limits, missing/unknown fields, and any unverified source claim also
  remain explicit. The output is evidence organization for human
  assessment only: it is never FAA approval, a safety-acceptance decision, or promotion authority.

### NIST SP 800-53 Rev. 5 HIGH control evidence map

- **OA-E1-002** A control may be `implemented` only with an exact existing Rust test or named CI
  job/step reference, and `oa-trace` verifies those references. `partial`, `planned`, and
  `inherited` records state missing facts; facility/hosting inheritance remains unverified until
  the responsible provider and boundary evidence are identified. These engineering dispositions
  are not compliance findings, an ATO, or FAA authorization.

## Privileged action audit log (E3, I10)

- **OA-AUDIT-001** Each audit record binds a positive principal ID, one declared registry role,
  action code, bounded ASCII target, positive caller-supplied nanosecond timestamp, bounded opaque
  details, sequence number and previous digest. Version 1 uses fixed-width fields, little-endian
  integers, zero-padded target/details, and the domain `OA-AUDIT-CHAIN-V1\0`; the record digest is
  SHA-256 over that full canonical encoding with the digest field zeroed. The first sequence is 1
  with an all-zero previous digest; each following sequence increments by one and binds the prior
  digest. No alternate encoding is accepted.
- **OA-AUDIT-002** The registry allows `monitor` to verify records, `operate` to release quarantine
  items and submit vulnerability intake, and `configure` to issue adaptations, certify, flip or
  roll back migration output, and disposition vulnerability findings. `operate` and `configure`
  may perform runway assignment and alert-acknowledgement actions. Higher roles may perform
  lower-level actions; a lower role is refused before
  the action commit. Principal IDs, role claims and timestamps are caller inputs; this registry
  provides no login, credential check, authenticated origin or authority validation.
- **OA-AUDIT-003** The shell log uses fixed-size records and an OS-held nonblocking exclusive
  lock on the opened log descriptor. Lock contention fails closed; closing the descriptor releases
  the lock, so no stale sidecar lock needs recovery. The shell verifies the supplied count and tail
  before appending, writes only at EOF, syncs the record and containing directory before returning
  a plain receipt value, and fails closed on I/O, lock or sync errors. A privileged mutation must
  consume the matching receipt value before commit; audit failure cannot invoke or commit that
  mutation. The value is not unforgeable or authenticated; principal and role claims remain caller
  inputs.
- **OA-AUDIT-004** Verification checks records in sequence and reports the first malformed,
  reordered, altered, deleted or truncated record. Every verify/read/append operation requires the
  caller's trusted expected record count and tail digest and refuses a shorter or longer log than
  that checkpoint. `oa-audit-verify` reports the first broken sequence and requires the checkpoint
  on every invocation. The log is capped at 65,536 records. This detects changes relative to the
  supplied checkpoint; a hash chain alone does not prevent full history rewriting together with
  replacement of that checkpoint, and it does not authenticate who wrote a record.
- **OA-AUDIT-005** Adaptation issue, certification, quarantine release, migration flip and
  migration rollback append a bounded record before committing their action. If a later action
  fails, its already-written intent remains visible for reconciliation; no failed action is
  reported as committed solely because an audit record exists.
- **OA-AUDIT-006** Every audit-log read, append destination, and parent directory synchronization
  path is checked by the production `oa-sealed` guard before filesystem access; read and append
  descriptors are verified after opening, and no append bytes are written until the destination
  descriptor is verified. On Linux, append opens the destination through the retained verified
  parent descriptor using `/proc/self/fd`, verifies and locks that same descriptor, and syncs that
  same parent descriptor; its leaf open refuses symlinks with `O_NOFOLLOW`. Append refuses on
  platforms without this directory anchoring. A sealed-path refusal or descriptor-verification
  error fails the audit operation before the associated committed action.
- **OA-AUDIT-007** The core principal registry accepts the existing bounded
  `OACERT-LOCAL-PRINCIPALS-V1` two-column grammar and `OACERT-LOCAL-PRINCIPALS-V2` rows with an
  explicit enabled/disabled status. Both require unique positive canonical decimal IDs and one
  `monitor`, `operate`, or `configure` role. The fixed table admits at most 128 rows and the parser
  admits at most 64 KiB; malformed framing, duplicate IDs, unknown roles, invalid status, excess
  rows, and unknown or disabled principals are explicit refusals. Action authorization first
  resolves the principal, then applies the existing three-role action matrix. This is local role
  configuration only; it does not authenticate a login, credential, principal origin, or authority.
- **OA-AUDIT-008** The shell registry loader opens a regular file through the production sealed
  path guard, reads from the verified descriptor under the 64 KiB byte cap, rejects size changes,
  hashes the exact bytes, and compares them with an independently supplied expected SHA-256 pin
  before parsing. The registry bytes do not supply their own trusted pin. Path, descriptor, pin,
  framing, and parse refusals return no registry.
- **OA-AUDIT-011** `oa-audit-verify --watch` re-verifies the audit log every second against an
  external checkpoint.
  - **Checkpoint.**
    - An `OA-AUDIT-WATCH-V1` config holds a nonzero generation, the expected record count, the
      expected tail digest and `refresh_ms`.
    - It is read through the sealed regular-file API, twice from one descriptor, and refused if
      the two reads differ.
    - No head computed from the log is trusted.
  - **States.**
    - **Pending/unverified:** the checkpoint does not match, or the sequence is truncated at or
      before the expected count.
    - **Pending/incomplete:** the next record is partial.
    - **Broken record:** a record is malformed, reordered, altered, or has an invalid role. A role or
      action refusal is reported apart from other chain breaks.
  - **Alarms.**
    - A count or tail mismatch becomes a checkpoint-divergence alarm after three stable polls.
    - A quiet log is not stale.
    - With `refresh_ms` positive, the publisher must advance the generation as a heartbeat; 0
      turns the stale alarm off.
    - One alarm instance is kept per class. Chain, role/action, checkpoint and monitor-unavailable
      alarms clear only after a fresh exact verification. A stale alarm clears only when the
      refresh contract is met.
  - **Bounds.** 86,400 polls (24 hours); per scan, 65,536 records plus one, to detect an overlong
    log; 1 MiB of output.
  - **Limits.** The checkpoint, the principal and the publisher are claims; none is authenticated
    or HSM-backed. The watch is not a migration gate or a vulnerability monitor.
- **OA-AUDIT-012** The technician-shell `oa-certification techops-status` command uses the same
  bounded `WatchPoller` as `oa-audit-verify --watch` to poll the audit log against the exact
  operator-supplied sealed checkpoint config. It emits the typed verification state, active alarm
  rows and existing Tech Ops alarm transitions in bounded output; only exact count-and-tail
  verification reports a verified count, and no computed tail is accepted or emitted. One process
  retains the fixed poll,
  heartbeat, divergence and alarm-instance state; each invocation is limited to 86,400 polls,
  24 hours, 65,536 expected records per poll plus one overflow-detection record, and 1 MiB output.
  It exits 3 unless every poll ends verified (OA-CERT-011).
  A one-shot query is an observation, not continuous monitoring. The checkpoint publisher and
  principal origin remain unauthenticated caller claims, and this feature provides no RMM
  transport, persistent alarm history, authenticated identity, or migration gate.
