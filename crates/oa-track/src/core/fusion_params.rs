//! Every tunable of the radar fusion layer as a named constant, each saying what sets it. Kept
//! apart from `params.rs` (the filters' constants). The gates are chi-square quantiles, not fits;
//! the geometry limits are airliner physics; the registration priors are assumptions, since no
//! sourced radar bias exists (docs/BENCHMARKS.md 3.1, "Gaps"): the sweep in the report is the
//! evidence, not these.

use crate::core::params::NS_PER_S;

// ---- Batching -------------------------------------------------------------------------

/// Plots are associated in time buckets of this length, ns (1 s). A rotating radar delivers a
/// scan over its whole period (4.8 s terminal, 12 s en route), and a plot waiting for the end of
/// the scan would be older than the tracker's out-of-order window. Plots in one bucket are
/// assigned jointly; a track still takes at most one plot per bucket. Plots a second apart are
/// different azimuth sectors, so they compete for the same track only at the edges of a bucket.
/// Set from the scan periods and the tracker's out-of-order window.
pub const BUCKET_NS: i64 = NS_PER_S;
/// How old a report timed in a bucket already processed may be and still be used, ns (10 s,
/// OA-TRK-088): the age is its time's distance behind the end of the newest processed bucket. It is
/// the tracker's own out-of-order window ([`crate::core::params::OOO_WINDOW_NS`], the shortest the
/// fusion's tracker ever has), so a used report is never refused by the tracker's clock.
pub const LATE_BOUND_NS: i64 = crate::core::params::OOO_WINDOW_NS;
/// The turn a track may have made in the time it is moved back, radians a second, when its history
/// does not reach that far. GUESS: the standard rate, 3 degrees a second.
pub const LATE_TURN_RATE_RAD_S: f64 = 3.0 * core::f64::consts::PI / 180.0;
/// Limit: events held waiting for their bucket (ADS-B measurements and plots each), 1 Mi.
pub const MAX_PENDING: usize = 1 << 20;

// ---- Gating ---------------------------------------------------------------------------

/// Horizontal gate on the squared Mahalanobis distance: chi-square, 2 degrees of freedom, tail
/// 1e-4.
pub const GATE_H_CHI2: f64 = 18.42;
/// Vertical gate: chi-square, 1 degree of freedom, tail 1e-4.
pub const GATE_V_CHI2: f64 = 15.14;
/// Gate on the sum (horizontal plus vertical), chi-square, 3 degrees of freedom, tail 1e-4; the
/// assignment's unassigned penalty is half of it per side.
pub const GATE_TOTAL_CHI2: f64 = 21.11;
/// Coarse window before the exact gate, metres: a plot more than this plus eight track standard
/// deviations from a track's bucket-start position (slant range or cross-range) is not tested.
/// Covers the motion within a bucket at 360 m/s with room; it only saves work, the exact gate
/// decides.
pub const COARSE_M: f64 = 3_000.0;
/// The standard coarse search radius, metres: the polar posting index is queried at this width.
/// It covers every track whose own window ([`COARSE_M`] plus eight standard deviations) is no wider,
/// that is, a standard deviation up to 187 m. A track with a wider window is on the wide list and
/// is included in each anonymous plot's candidate set.
pub const COARSE_STD_M: f64 = 4_500.0;
/// Limit: tracks on the wide list of one association, 4,096 (the tracks with a standard deviation
/// above 187 m: starved tracks and the coarse ones; the limit is far above what the stress
/// traffic makes). Past it a track is left out of that association and counted.
pub const WIDE_TRACKS_MAX: usize = 4_096;
/// A plot held rather than applied when another track is within this cost (chi-square units) of
/// its assigned track. About one standard deviation of the cost difference of two tracks 2
/// sigma apart; set from the swap counts of the crossing runs.
pub const AMBIGUITY_MARGIN: f64 = 4.0;
/// Limit: live tracks considered for one radar's association, 65,536 (the whole-NAS capacity
/// of 38,000 with room). [`crate::fusion::fusion_new`] refuses a tracker holding more, so no live
/// track is ever left out of an association.
pub const MAX_ASSOC_TRACKS: usize = 65_536;
/// Limit: slots of each per-key table of the fusion layer (hold runs per track and radar, and
/// what registration remembers of each address), 131,072. Each is bounded by an entry count of
/// at most [`MAX_ASSOC_TRACKS`] (the hold table evicts at that count, the address table is cut
/// back to the tracker's capacity, itself at most that); open addressing wants a load of one
/// half or less for short probes, so twice the bound, a power of two. A new key into a full table
/// is refused and counted; the table never grows.
pub const KEY_TABLE_SLOTS: usize = 2 * MAX_ASSOC_TRACKS;
const _: () = assert!(KEY_TABLE_SLOTS.is_power_of_two() && KEY_TABLE_SLOTS >= 2 * MAX_ASSOC_TRACKS);
/// Limit: records of radar-only tracks the fusion layer keeps for its caller, 65,536. Past it
/// new records are counted and dropped; a long-running caller drains them
/// ([`crate::fusion::fusion_take_radar_tracks`]).
pub const MAX_TRACK_RECS: usize = 65_536;

// ---- Radar-only initiation ------------------------------------------------------------

/// Hits needed to confirm a radar-only track (the M of M-of-N, docs/M3_DESIGN.md section 3).
pub const RADAR_INIT_M: u8 = 3;
/// Scans the M must fall in, counting the first (the N).
pub const RADAR_INIT_N: u8 = 4;
/// Largest ground speed a candidate pair of plots may imply, m/s (700 kt; radar plots carry no
/// category or ground speed for the speed rule of `oa_adsb::jump_verdict`).
pub const CAND_MAX_SPEED_MPS: f64 = 360.0;
/// Slack added to every candidate gate, metres (plot noise at long range).
pub const CAND_SLACK_M: f64 = 400.0;
/// Largest acceleration a candidate's third plot is allowed to disagree with a straight line by,
/// m/s^2 (a 6 degree/s turn at 250 m/s is 26). Set from the turn rates of the clip.
pub const CAND_MAX_ACCEL_MPS2: f64 = 30.0;
/// Largest climb or descent rate a candidate's altitudes may imply, ft/s (6,000 ft/min).
pub const CAND_MAX_VRATE_FPS: f64 = 100.0;
/// Altitude slack of the candidate gate, feet (three Mode C quanta).
pub const CAND_ALT_SLACK_FT: f64 = 300.0;
/// Limit: candidates alive at once, 16,384.
pub const MAX_CANDIDATES: usize = 16_384;

// ---- Registration ---------------------------------------------------------------------

/// Prior standard deviation of a radar's range bias, metres. Ours, from the range biases the
/// estimator found on 20 radars of four STARS recordings (3 at Knoxville, 3 at Sarasota, 14 at
/// Potomac, two recordings of the Potomac radars; one Potomac radar had no reference): the
/// largest is 150 m (QBE), 2 sigma of 75 m. See OA-TRK-445 for the table.
pub const REG_PRIOR_SIGMA_RANGE_M: f64 = 75.0;
/// Prior standard deviation of a radar's azimuth bias, degrees. Ours, from the same 20 radars:
/// the largest is 0.2216 degree (RIC), 2 sigma of 0.1108, rounded up to 0.12.
pub const REG_PRIOR_SIGMA_AZ_DEG: f64 = 0.12;
/// The largest the prior of a radar that cannot take a reference widens to, range (metres) and
/// azimuth (degrees): the earlier assumed prior, four sigma of which (1 km, 1 degree) is how far
/// a reference may lie from a radar's plots and still be taken.
pub const REG_PRIOR_SIGMA_RANGE_MAX_M: f64 = 250.0;
pub const REG_PRIOR_SIGMA_AZ_MAX_DEG: f64 = 0.25;
/// How many residuals of eligible references (they need not agree), while no reference has been
/// taken and the radar is not suspect, the gate must refuse on one axis, all on the same side,
/// before the prior of that axis is widened one step; the largest prior above bounds the effect.
/// A guess:
/// on the four recordings no radar was refused this often before it took a reference.
pub const REG_WIDEN_AFTER_GATED: u32 = 20;
/// A widening step multiplies the prior sigma by this, up to the largest above.
pub const REG_WIDEN_FACTOR: f64 = 2.0;
/// Random-walk density of the range bias, m^2 per second (0.03 m per root second). A bias that
/// is mechanical alignment drifts slowly; set from the stability of a real radar once data
/// exists; the simulator's bias is constant.
pub const REG_Q_RANGE_M2_PER_S: f64 = 1.0e-3;
/// Random-walk density of the azimuth bias, degrees^2 per second.
pub const REG_Q_AZ_DEG2_PER_S: f64 = 1.0e-9;
/// A residual more than this many standard deviations from the estimate is not used.
pub const REG_GATE_SIGMAS: f64 = 4.0;
/// Reference tracks must have at least this NACp on their latest ADS-B report ("high
/// integrity", docs/M3_DESIGN.md section 3: NACp 9 is a 95 % bound of 30 m).
pub const REG_MIN_NACP: u8 = 9;
/// Reference tracks must have a predicted position standard deviation (each axis) of at most
/// this, metres.
pub const REG_MAX_TRACK_SIGMA_M: f64 = 15.0;
/// The reference track's latest ADS-B update must be no older than this, ns.
pub const REG_MAX_ADSB_AGE_NS: i64 = 5 * NS_PER_S;
/// ADS-B updates a reference track must have had.
pub const REG_MIN_ADSB_UPDATES: u32 = 3;
/// Plots closer than this are not used for registration (the cone near the antenna), metres.
pub const REG_MIN_RANGE_M: f64 = 5_000.0;
/// The estimates are published at most this often, ns.
pub const REG_PUBLISH_NS: i64 = 10 * NS_PER_S;
/// Limit: published estimates per radar, 1 Mi (a day at one per 10 s is 8,640).
pub const REG_HISTORY_MAX: usize = 1 << 20;
/// Per-source published registration samples in the 543-source (68-unit) network profile: one
/// sample per [`REG_PUBLISH_NS`] (10 s) is at most 8,640 a day, a bound of the publishing rule
/// (the hour of data measured 360), and the cap is that day plus a 4 hour margin, 10,080 (28
/// hours). It is a diagnostic-history cap; hitting it is counted and never affects registration
/// decisions.
pub const NETWORK_REG_HISTORY_MAX: usize = 10_080;
/// Largest bias the estimator accepts, range metres and azimuth degrees; an estimate beyond is
/// counted and held at the limit (a radar that far off is faulty, not mis-registered).
pub const REG_LIMIT_RANGE_M: f64 = 2_000.0;
pub const REG_LIMIT_AZ_DEG: f64 = 2.0;

/// Reference aircraft a radar's estimator holds by default (a slot each; a configuration value,
/// `FusionConfig::reg_ref_slots`). A scan of a busy radar has a few hundred eligible aircraft,
/// and a reference needs [`REG_REF_MIN_SAMPLES`] residuals in its own slot before it counts, so
/// the slots must outnumber the aircraft that are eligible together.
pub const REG_REF_SLOTS: usize = 256;
/// Limit: the slots a radar's estimator may be configured with (each residual is compared with
/// every slot).
pub const REG_REF_SLOTS_MAX: usize = 4096;
/// A reference's slot is given up when its aircraft has made no residual for this many scans of
/// the radar: long enough for an aircraft to miss a few scans (a dropped plot, a moment out of
/// the reference rules) and keep what it has averaged; short enough that a departed aircraft
/// frees its slot within half a minute at a terminal radar and a minute and a quarter en route.
pub const REG_REF_STALE_SCANS: u32 = 6;
/// The scan period assumed for an estimator made without one, ns (a terminal radar's 4.8 s,
/// rounded up).
pub const REG_DEFAULT_SCAN_NS: i64 = 5 * NS_PER_S;
/// A reference's mean residual averages at most this many residuals (older ones fade).
pub const REG_REF_MEMORY: u32 = 10;
/// Residuals a reference must have made before it counts or is counted on: five plots of 70 m
/// scatter average to 31 m, so a 150 m disagreement is five standard deviations of the mean.
pub const REG_REF_MIN_SAMPLES: u32 = 5;
/// Distinct current references needed before any residual is used: the median of the others
/// then has two or more members besides a lone liar, so one spoofed or faulty reference is
/// outvoted. Set from how many ADS-B aircraft a radar sees; raise it where there are many.
pub const REG_MIN_REFS: usize = 4;
/// A reference is current if it made a residual within this long, ns (two minutes: several scans
/// of an en route radar).
pub const REG_REF_WINDOW_NS: i64 = 120 * NS_PER_S;
/// A reference's mean must be within this many standard deviations of the difference to the
/// median of the others' means: chi-square-ish 3 sigma, so a lone honest reference is refused
/// about 0.3 % of the time and a 150 m liar among 70 m plots after five residuals is refused.
pub const REG_AGREE_SIGMAS: f64 = 3.0;
/// Residuals a reference must have made, and found steady, before it counts or is counted on:
/// the same five as [`REG_REF_MIN_SAMPLES`], so no reference waits longer than it did. The spread
/// of the plot-to-ADS-B residual over this many scans must be within [`REG_STABLE_SIGMAS`] of the
/// residual's own standard deviation. Five give four degrees of freedom, so a reference whose
/// spread equals the noise is refused with probability exp(-18) x 19, about 3 in 10^7 a block,
/// and one whose residual wanders by more than three noise sigmas over about 24 s (a position
/// that drifts or jumps against the radar's plots) is refused. A constant offset has no spread
/// and is not found by this (see [`REG_SUSPECT_SIGMAS`] and [`REG_RATE_LIMIT_RANGE_M_PER_MIN`]).
pub const REG_STABLE_SCANS: u32 = 5;
/// A reference is steady if the standard deviation of its last [`REG_STABLE_SCANS`] residuals is
/// at most this many times the standard deviation of a residual (the radar's noise at that range
/// plus the reference's own).
pub const REG_STABLE_SIGMAS: f64 = 3.0;
/// The published range bias may move at most this far in a minute once it is established
/// ([`REG_RATE_ARM_SIGMA_M`]), metres. A guess, not a sourced drift: no measured radar bias
/// history exists here. The model's own assumption is [`REG_Q_RANGE_M2_PER_S`], 0.25 m of
/// one-sigma drift a minute; this is eight times that, so a slow pull of 50 m a minute reaches
/// 80 m in forty minutes and no more. A realigned radar is followed at this rate too.
pub const REG_RATE_LIMIT_RANGE_M_PER_MIN: f64 = 2.0;
/// The same for the azimuth bias, degrees a minute (about 2 m at 60 km; eight times the one-sigma
/// drift of [`REG_Q_AZ_DEG2_PER_S`], 0.00024 degrees a minute).
pub const REG_RATE_LIMIT_AZ_DEG_PER_MIN: f64 = 0.002;
/// The rate limit holds an axis once its standard deviation is at or below this, metres, and the
/// estimate has been in use for [`REG_RATE_ARM_NS`]: before that the estimate is still being
/// found from the prior and must move freely (its variance can fall faster than its error does).
pub const REG_RATE_ARM_SIGMA_M: f64 = 10.0;
/// How long the estimate must have been in use before the rate limit holds, ns: an hour. Before
/// that the estimate is being found and a realigned radar is followed at the speed of the
/// filter (OA-TRK-075); after it the estimate is the radar's established registration and a
/// realignment is followed at the rate limit. A guess, fixed so that the realignment the
/// registration tests make inside twenty minutes still takes effect.
pub const REG_RATE_ARM_NS: i64 = 3_600 * NS_PER_S;
/// The same for the azimuth axis, degrees.
pub const REG_RATE_ARM_SIGMA_AZ_DEG: f64 = 0.02;
/// The rate limit counts movement in windows of this length, ns.
pub const REG_RATE_WINDOW_NS: i64 = 60 * NS_PER_S;
/// An update that would move the estimate by more than this many of its own standard deviations
/// while new radar-only tracks are starting where a dissenting reference's plots fall is not
/// applied (registration suspect).
pub const REG_SUSPECT_SIGMAS: f64 = 3.0;
/// How long a large move kept without new radar-only tracks about can still be taken back when
/// they appear, ns: ten minutes, as long as the ghosts of a displaced reference take to form
/// once the estimate has followed it (a guess; the scenario tests show them within seven).
pub const REG_SUSPECT_HOLD_NS: i64 = 600 * NS_PER_S;
/// New radar-only tracks within [`REG_REF_WINDOW_NS`] that count as "appearing": two, so one
/// stray plot does not.
pub const REG_SUSPECT_BIRTHS: usize = 2;
/// A suspect radar clears itself after this long, ns, with no new radar-only track started where
/// a dissenting reference's plots fall. Ten minutes, the hold above: a displaced reference is
/// stable after [`REG_STABLE_SCANS`] scans and its ghost forms after a few more, about two
/// minutes on a 12 s radar, and a new lying aircraft enters coverage on the scale of minutes; a
/// ramp that is still growing keeps making them. A guess, the scenario tests show the times.
pub const REG_SUSPECT_CLEAR_NS: i64 = 600 * NS_PER_S;
/// Residuals of agreeing references needed to clear: [`REG_MIN_REFS`] references of
/// [`REG_STABLE_SCANS`] scans each.
pub const REG_SUSPECT_CLEAR_RESIDUALS: u32 = REG_MIN_REFS as u32 * REG_STABLE_SCANS;
/// CUSUM allowance, in standard deviations: shifts under twice this are not chased.
pub const REG_CUSUM_K: f64 = 0.5;
/// CUSUM decision threshold, in standard deviations: with the allowance above, a false restart
/// of an honest radar is about once in a million residuals; a 2 sigma shift (150 m at 70 m of
/// plot scatter) is found in about eight.
pub const REG_CUSUM_H: f64 = 12.0;
/// Each standardised residual enters the CUSUM clipped to this many standard deviations, so a
/// few wild plots cannot count as a shift.
pub const REG_CUSUM_CLIP: f64 = 3.0;

// ---- Capacity -------------------------------------------------------------------------

/// Maximum sources in one radar work unit. Existing unit limits remain unchanged.
pub const MAX_RADARS: usize = 8;
/// Maximum bounded units in the opt-in network profile: 68 units of 8 physical sources. 68 is
/// ceil(543 / 8), 543 being the secondary-radar site count of the generated contiguous-US grid
/// the product feeds the profile (R4a requirement; the grid size is the product's, not measured
/// here). Units are consecutive groups of 8 sites in physical-sensor-id order.
pub const MAX_RADAR_NETWORK_UNITS: usize = 68;
/// Plots of one source accepted in one bucket in the network profile, 512. Measured on the real
/// 13 Nov 2026 hour clip (`hour.clip`) over the generated 543-site, 70 NM grid with the first ten
/// minutes simulated (about 1.17 million plots): the most plots any one site produced in one
/// 12 s scan was 224 (and 52 in one 1 s bucket), so 2 x 224 = 448, rounded up to the power of two
/// 512. Plots beyond it are refused and counted per source (`bucket_plot_overflow_radar`). The room
/// is the eight sources of a work unit's lists plus one pool of the bucket's plots shared by all the
/// sources, not 512 reserved for each source.
pub const NETWORK_RADAR_PLOTS_MAX: usize = 512;
/// Slots of one source's `(track, source)` freshness map in the network profile, 2,048. The same
/// run: the most distinct aircraft one site saw in the six scans (`RADAR_INIT_N + 2`) an entry
/// is kept for was 306, so 2 x 306 = 612, rounded up to the power of two 1,024 live entries; the
/// map prunes at half full and so needs twice that, 2,048 slots.
pub const NETWORK_PLOT_SCAN_SLOTS: usize = 2_048;
/// Inputs of each kind (addressed, plots) waiting for their bucket at once in the network
/// profile, 16,384. Plots, measured on the real 13 Nov 2026 hour over the generated 543-site grid
/// (`hour.clip`, 150 s, one call a second): at most 3,049 plots waited at once (869 at 120 sites),
/// so 2 x 3,049 = 6,098, which 8,192 covered. Addressed (ADS-B) inputs wait for the whole 1 s
/// bucket, so the queue must hold one report a second from every track the profile can hold: the
/// largest offline profile's 12,288 tracks, rounded up to the power of two 16,384. The mixed
/// 10,500-target, 64-radar test offered 8,400 ADS-B reports a second and 8,192 refused 208 of them
/// every second (2 Dec 2026). Inputs beyond it are lost and counted (`pending_overflow`); addressed
/// inputs are lost by a rotation that spreads the losses over the aircraft, not the newest every
/// second. It also sizes the ready lists and the bucket events.
pub const NETWORK_PENDING_MAX: usize = 16_384;
/// Waiting reports looked at, from the place the rotation reached, for one that is not an
/// emergency code when a full addressed queue sheds a report, 64. A run of emergency reports
/// longer than that leaves the new ordinary report refused, so a flood of 7700 costs a bounded
/// scan for each report (a few thousand queued emergencies cannot make a loss cost a whole queue).
pub const SHED_SCAN_MAX: usize = 64;
/// Work an advance may spend on buckets it has already processed before the rest wait for the
/// next one (OA-TRK-088): tracks visited, pairs tested, initiation and index work, and
/// [`LATE_WORK_PER_REPORT`] a report and a forecast from a track's history. One bucket may run
/// past it. GUESS: 10,000 aircraft with 3 s plots and ADS-B 2 s late spend 4.4 million an
/// advance, 9.1 million with every address new.
pub const LATE_WORK_MAX: u64 = 12_000_000;
pub const LATE_WORK_PER_REPORT: u64 = 12;
/// Sets of the table of processed plots that knows an exact copy (4 plots a set): 131,072 plots
/// in the network profile, where the busiest measured 10 s hold about 30,000, and 16,384 else.
pub const NETWORK_SEEN_PLOT_SETS: usize = 1 << 15;
pub const SEEN_PLOT_SETS: usize = 1 << 12;
pub const SEEN_WAYS: usize = 4;
/// How many plots of its radar and time a plot is looked for among, to find the plot it repeats.
pub const REPEAT_LOOK_BACK: usize = 16;
/// Gated pairs one source forms in one bucket in the network profile, 256. The same run: the most
/// pairs any one source formed in one 1 s bucket was 83 (81 at 120 sites; at most 52 plots), so
/// 2 x 83 = 166, rounded up to the power of two 256. Pairs beyond it are not formed and the
/// bucket is counted capped, as for [`MAX_BUCKET_PAIRS`].
pub const NETWORK_BUCKET_PAIRS_MAX: usize = 256;
/// Maximum physical radar sources in the opt-in network profile.
pub const MAX_NETWORK_RADARS: usize = MAX_RADARS * MAX_RADAR_NETWORK_UNITS;
/// Radar-only tracks are keyed above every 24-bit address (and the non-ICAO bit 24).
pub const KEY_RADAR_BASE: u32 = crate::core::types::RADAR_KEY_BASE;
/// Limit: plots of one radar associated in one bucket; later ones are counted and dropped (a
/// flooded bucket must cost a bounded amount). Far above any real scan: a radar delivers a few
/// hundred plots a scan, a bucket is one second of it.
pub const MAX_BUCKET_PLOTS: usize = 16_384;
/// Limit: gated candidate pairs of one association; pairs beyond are counted and not formed.
pub const MAX_BUCKET_PAIRS: usize = 1 << 18;
/// Limit: charged association work in one bucket, all radars of one eight-source work unit, 1 Mi:
/// each candidate visit
/// and each exact pair costs one unit. This is a work budget, not a measured time or latency bound.
pub const MAX_BUCKET_TESTS: usize = 1 << 20;
/// Limit: polar posting construction and query work of one bucket, all radars of one eight-source
/// work unit, 16 Mi.
/// The per-radar wide-track classification pass and posting-build pass each charge input-track
/// visits; posting ordering charges its in-place heapsort operations. Queries charge prefix
/// probes, inspected postings, and candidate ordering. Exhaustion makes that radar's anonymous
/// graph incomplete, so OA-TRK-299 defers it whole.
pub const MAX_BUCKET_POLAR_WORK: usize = 1 << 24;
/// Limit: ordering candidates of plots whose coarse lists exceed their remaining visit share.
/// At most one plot per radar per bucket uses this allowance. For n supported tracks, reserve
/// 2n for distance calculation and retained keys, 3n for the outer heap loops, and at most
/// 1.5n sift paths of floor(log2(n)) levels with up to four charges per level. This covers the
/// entire ordering even at the configured track limit. An incomplete ordering defers its gates.
pub const MAX_ASSOC_ORDER_WORK: usize =
    MAX_ASSOC_TRACKS * (5 + 6 * MAX_ASSOC_TRACKS.ilog2() as usize);
/// Initiation work units shared by every radar in one eight-source work unit in one bucket. One
/// million units matches the
/// existing association work ceiling, so their separate caps give two million charged units
/// combined. One unit is a candidate visit or exact pair. Grid construction charges input visits
/// and bounded sorting work. Queries charge each column, probe, and key visit.
/// The sole refusal-accounting pass is separate and is bounded by
/// `MAX_RADARS * MAX_BUCKET_PLOTS` (131,072) plot-slot visits
/// per bucket; `FusionStats::init_refusal_pass_visits` reports that work.
pub const MAX_INIT_WORK: usize = 1 << 20;
/// Limit: tracks (and candidates) in one association solve.
pub const MAX_SOLVE_TRACKS: usize = if MAX_ASSOC_TRACKS > MAX_CANDIDATES {
    MAX_ASSOC_TRACKS
} else {
    MAX_CANDIDATES
};

// ---- Scratch capacities (RULESET C2, C3) ----------------------------------------------
//
// Every buffer the processing path fills is made once, at `fusion_new`, with one of the
// capacities below or above, and cleared and reused after that. The analysis is the one the
// limits above carry: the whole-NAS capacity is 38,000 tracks, a radar delivers a few hundred
// plots a scan (a bucket is one second of it), and each limit is far above that. A buffer that
// reaches its capacity refuses the item and counts it (`FusionStats::scratch_full`, or the
// counter of the limit it is the size of); it is never grown.

/// Capacity of the plots of one radar in one bucket, which is also the decision,
/// anonymous-plot, converted-plot, hard-plot and candidate-plot lists of each source of a work
/// unit: a bucket takes at most [`MAX_BUCKET_PLOTS`] of a radar's plots, so none of them can need
/// more.
pub const RADAR_PLOTS_MAX: usize = MAX_BUCKET_PLOTS;
/// Capacity of the inputs ready to process at one call, ADS-B and plots each: at most what can be
/// pending, [`MAX_PENDING`].
pub const READY_MAX: usize = MAX_PENDING;
/// Legacy one-work-unit capacity of the time-ordered bucket events. The network profile derives
/// exact capacity from configured source count and refuses beyond pending/source bounds.
pub const BUCKET_EVENTS_MAX: usize = MAX_PENDING + MAX_RADARS * MAX_BUCKET_PLOTS;
/// Absolute event capacity of the largest admitted 68-unit network profile, at every source's
/// plot limit. What a profile reserves is the pending reports plus one event for each plot of its
/// bucket pool, at most [`NETWORK_PENDING_MAX`], since a bucket's plots all come from the queue.
pub const NETWORK_BUCKET_EVENTS_MAX: usize =
    NETWORK_PENDING_MAX + MAX_NETWORK_RADARS * NETWORK_RADAR_PLOTS_MAX;
/// Capacity of the candidate indices of one radar's association: the candidates, at most
/// [`MAX_CANDIDATES`].
pub const CAND_IX_MAX: usize = MAX_CANDIDATES;
/// Bitset words for ordering the candidate pool indexes without comparison sorting.
pub const CAND_ORDER_WORDS: usize = MAX_CANDIDATES.div_ceil(64);

/// The standard reach of a candidate in initiation, metres: a candidate whose plots can lie no
/// further than this from its predicted place (the gate radius at the longest interval of the
/// bucket, the drift of the prediction over the bucket and the noise, with margin) is in the grid
/// of candidates; one that can lie further is on the wide list.
pub const INIT_STD_M: f64 = 6_000.0;
/// Side of a cell of the grid of candidates, metres: the reach of the grid's plots (the standard
/// reach and the noise of the plot) is within one cell either side in nearly every case.
pub const INIT_CELL_M: f64 = 12_000.0;
/// Limit: candidates on the wide list of one radar's initiation, 1,024 (a candidate lives at most
/// [`RADAR_INIT_N`] scans and the wide ones are the starved: one hit, a long interval). Past it a
/// candidate is not tested in that bucket and is counted.
pub const INIT_WIDE_MAX: usize = 1_024;

/// A plot with a Mode S address is applied to the track of that address only if its distance
/// from the track (horizontal plus vertical, squared Mahalanobis) is below this: chi-square, 3
/// degrees of freedom, tail about 8e-11. Far wider than the ordinary gate (an address is strong
/// evidence, and the filter's own jump gate still counts and tests it), so only a gross
/// mismatch (another aircraft on the address, a corrupt plot) is refused.
pub const HARD_GATE_CHI2: f64 = 50.0;
/// A track whose last this many plots were all held for ambiguity takes the next one on the
/// assignment's own evidence. Isolated holds (a plot without Mode C between two aircraft at one
/// place and two altitudes) never reach it, so identity is still not decided by kinematics where
/// the ambiguity is brief; two aircraft that stay together (a formation, a close parallel pair)
/// would otherwise never be updated, their tracks would coast off, and every plot would start
/// new tracks beside them. Set from the pair worlds: 2 keeps their swap counts at the held
/// design's (docs/BENCHMARKS.md, M3 step 2 report).
pub const HOLD_MAX_RUN: u8 = 2;
/// A Mode S plot outside the wide gate of its address's track marks the track as contradicted by
/// radar for this many scans of that radar after the plot, so the mark stays through a scan or two
/// that happen to miss the aircraft and clears after this many clean ones. Three scans: a
/// terminal radar's ten seconds, an en route radar's thirty-six.
pub const RADAR_DISAGREE_SCANS: i64 = 3;
/// Limit: assignment log rows (scoring runs).
pub const ASSIGN_LOG_MAX: usize = 4 << 20;
/// Limit: rows in the opt-in association-forensics sidecar. The fixed columns are allocated at
/// start only when requested; overflow is counted and the tracker continues unchanged.
pub const ASSOC_FORENSICS_MAX: usize = 1 << 20;

/// Vertical-gate allowance for a change of climb rate since the track's last update, one
/// standard deviation, feet per minute: the gate variance grows by (this x the time since the
/// last update, at most [`GATE_MANEUVER_MAX_DT_S`])^2. The cost does not (a pair inside the gate
/// only by this allowance costs [`RESCUED_COST_FRACTION`] of the total gate), so the allowance
/// widens what a track may take and never what it prefers. Set from the real-clip runs: the
/// climb rate of an aircraft changes by 500 to 2,100 ft/min between two plots in 20 of the 34
/// terminal and 15 of the 24 en-route second tracks started while the first was alive (see the
/// re-pin note of `PINNED_CLIP_DIGESTS`); a sweep of 400 to 1,000 found the wrong plots of the
/// five runs no higher than with the allowance off up to 700 and higher in the two-radar run
/// (65 to 82) and the terminal run (2 to 9) from 800. Applied alone, without the separate cost,
/// the allowance had raised the en-route position error from 260 m to 2,000 m (wrong
/// aircraft taken).
pub const GATE_VRATE_SIGMA_FPM: f64 = 700.0;

/// Horizontal-gate allowance for a manoeuvre since the track's last update, metres per second
/// squared: the gate covariance grows by (0.5 x this x the time since the last update, at most
/// [`GATE_MANEUVER_MAX_DT_S`])^2 in each axis (the cost does not, see [`RESCUED_COST_FRACTION`]).
/// OFF (0): the study measured it. At 8 m/s^2 the synthetic terminal world's duplicate tracks
/// (a track lost at a turn onset and started again) fall from 8 to 6 of 44 aircraft, but on the
/// real-clip shapes identity swaps rise from 66 to 101 in 41,543 terminal plots.
pub const GATE_MANEUVER_MPS2: f64 = 0.0;

/// The time since the last update beyond which the allowances stop growing, seconds. Without
/// the limit a track that has missed a turn is held with a velocity wrong by the whole speed
/// (the 12 s en-route scans with the allowance on).
pub const GATE_MANEUVER_MAX_DT_S: f64 = 6.0;

/// The cost, as a fraction of the total gate, of a pair that is inside the gate only by the
/// manoeuvre allowance (and of any pair costing more): just under the gate, so that it is
/// assigned only if nothing better wants either side.
pub const RESCUED_COST_FRACTION: f64 = 0.999;

/// How many of the plot's own standard deviations a plot may lie beyond the farthest an aircraft
/// can have flown since the track's last update (the speed bound of OA-TRK-416 times the time)
/// before it is refused as another object's (OA-TRK-437).
pub const SPEED_REFUSE_SIGMAS: f64 = 3.0;

/// Scans without a plot after which a track is coasting for the association (OA-TRK-439).
pub const COAST_SCANS: i64 = 3;

/// Standard deviation, metres, of a coasting track's position that no covariance is allowed to
/// shrink below (OA-TRK-439): 3 sigma of it covers a 70 m plot and a few seconds of manoeuvre.
pub const COAST_TIGHT_SIGMA_M: f64 = 500.0;

/// Error, m/s, of the velocity a radar track carries: two plots of 150 m standard deviation 12 s
/// apart give 18 m/s, and a track of a few plots about 15. It grows the coasting gate with the time
/// since the last plot, so a straight aircraft that was missed for a minute is still taken.
pub const COAST_VEL_ERR_MPS: f64 = 15.0;

/// Standard deviations the coasting gate is wide.
pub const COAST_TIGHT_SIGMAS: f64 = 3.0;

/// The gate, metres, a plot must lie inside to join a track that has coasted [`COAST_SCANS`] scans
/// or more `dt_s` seconds, unless its code matches (OA-TRK-439): three of the larger of
/// `hypot(500 m, 15 m/s x dt_s)` and the track's own standard deviation `sigma_m` (at most the cap
/// of the coarse window, 772 m at 12 s). It is 2.2 km at 36 s, 2.6 km at 48 s and 3.1 km at 60 s,
/// where the coarse window is at most 9.2 km.
pub fn coast_gate_m(dt_s: f64, sigma_m: f64) -> f64 {
    COAST_TIGHT_SIGMAS
        * oa_math::max_f64(
            oa_math::hypot(COAST_TIGHT_SIGMA_M, COAST_VEL_ERR_MPS * dt_s),
            sigma_m,
        )
}

/// An address-keyed track with no ADS-B report for this long is unconfirmed (OA-TRK-440), ns.
pub const ADSB_SILENT_NS: i64 = 15_000_000_000;

/// Plots, held in a row, with a different discrete Mode 3/A code and a residual over
/// [`CODE_MISMATCH_RESIDUAL_M`] or three standard deviations of the track, whichever is larger,
/// that end an ADS-B-silent address-keyed track (OA-TRK-440). The run is consecutive.
pub const CODE_MISMATCH_PLOTS: u8 = 2;
pub const CODE_MISMATCH_RESIDUAL_M: f64 = 1_000.0;

/// Address adoption (OA-TRK-443): the horizontal gate, a chi-square on two degrees of freedom at
/// the 99 % level (9.21), and a plain distance bound, metres, inside which an ADS-B report and a
/// radar-born track may be the same aircraft. The bound (1 NM) keeps a track with a very wide
/// covariance from passing on width alone.
pub const ADOPT_CHI2: f64 = 9.21;
pub const ADOPT_MAX_M: f64 = 1_852.0;
/// The most Mode C difference, feet, between the report or the address track and the radar-born
/// track (the birth join's slack, 300 ft).
pub const ADOPT_ALT_FT: f64 = 300.0;
/// Consecutive radar updates a radar-born track and an address track must agree through, with no
/// other candidate, before the radar-born track retires into the address track.
pub const ADOPT_RUN: u8 = 3;
/// The bounds of the adoption's tables, each about twice the most seen on four real recordings
/// (Knoxville and Sarasota with ADS-B, two Potomac hours of 12 radars without): followed pairs at
/// once 22 (48), keys taken in one bucket 2 (4), records held per minute of data when the
/// consumer empties them each minute 14 (32). A full table refuses the adoption or the retirement
/// and counts it; none grows.
pub const ADOPT_PAIRS_MAX: usize = 48;
pub const ADOPT_RENAMES_MAX: usize = 4;
pub const ADOPT_LOG_MAX: usize = 32;
/// A followed pair not seen agreeing for this long (three 12 s scans) starts again, ns.
pub const ADOPT_PAIR_AGE_NS: i64 = 36_000_000_000;
/// A track's held Mode 3/A code counts only if it was given within this long of the decision, on
/// either side of it (three 12 s scans, the pair's age): an older code says nothing of whom the
/// track follows now, and counts as unknown.
pub const ADOPT_CODE_AGE_NS: i64 = 36_000_000_000;
/// An address track takes a radar track into itself only while an ADS-B report of its address is
/// this fresh (the silence after which OA-TRK-440 marks the identity unconfirmed): the radar
/// track is not retired into a track whose aircraft has gone silent.
pub const ADOPT_ADSB_AGE_NS: i64 = 15_000_000_000;
/// The agreeing plots of a pair must span at least this long: 4.5 s, a little under the shortest
/// scan of a terminal radar (4.8 s), which guards against one scan seen by several radars at once.
/// It does not prove independent scans (three radars with offset phases can span 4.5 s inside one
/// 12 s period); see the hole ADDR-ADOPT-SCAN-INDEPENDENCE.
pub const ADOPT_MIN_SPAN_NS: i64 = 4_500_000_000;
/// Work one bucket may spend: searches of the live tracks for a new address, and pairs read to
/// find the competitors of ambiguous plots. Beyond them a search or a read is skipped and counted.
pub const ADOPT_SCANS_PER_BUCKET: usize = 32;
pub const ADOPT_PAIR_READS_PER_BUCKET: usize = 16_384;
