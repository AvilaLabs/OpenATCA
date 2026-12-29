# Safety nets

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
  The identifiers of inhibitions and alert controls are one counter that is not a lifetime count: after the last
  one before `u32::MAX` it comes round to 1 and passes over any identifier a control still holds.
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
  out-of-date obstacles, refused weather and terrain tiles not loaded (OA-REG-101) are held this way, so no reason hides another.
- **OA-SAF-025** A configuration key is described by one `KeyDoc` row: name, type, unit, the lowest and highest
  value allowed (each end included, excluded, unbounded, or set by another key), what it does and any further
  condition. A value is admitted when it is finite and inside both ends; a bound set by another key is left to
  the check that compares the two fields. A net's configuration check refuses a key with the key's name, and the
  handbook's adaptation table is written from the same rows.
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
  decrease in a relevant counter is displayed as inconsistent health.  A radar whose registration is suspect (OA-TRK-074) is shown as `REG SUSPECT <radar> <count>`, the
  count being the number of times it has been raised; the line is not shown when it is not suspect. A radar whose
  registration is not converging (OA-TRK-445: no reference taken though its prior has widened to the largest) is shown as
  `REG NOT CONVERGING <radar> <count>`, the count being the number of times it has been raised, and suspect takes the line when both are raised.
- **OA-DSP-074** Raw publication recovery verifies exact input, adaptation, receipt/settings and
  ordered-frame witness provenance before admitting an existing completed output prefix.
- **OA-DSP-075** Restart publication verifies completed prefix bytes without replacement and
  publishes only the ordered missing suffix and closed manifest. Partial staging and publication
  interruption must not silently replace completed files or accept damaged output.
- **OA-DSP-076** All cooperating publishers, including overwrite writers, hold one same-host
  exclusive lock through validation, removal and final publication. This is not distributed fencing
  or restoration of tracker/process state.

## M5 — Conflict alert (oa-ca)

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
  - The production cap is `R95_CAP_M` (`oa-ca`), 100 km, the largest the configuration check allows (a
    tenth of the solver's radius bound); the regional session, the scope replay and the demo engine all read
    that one constant. It was 20 km. A poor track widens the alert and never hides it, so a cap that
    held a track's radius below its own uncertainty checked that aircraft with a smaller radius than the
    tracker said: an unconfirmed move (RT-239) widens a row to cover the old path and the new position, and
    a coasting track with no velocity grows by the 150 m/s prior. The EUROCONTROL STCA specification
    (SPEC-0108) and its guidance (GUID-123, Table 3-2) leave the handling of track quality to the
    system, so the choice is this system's, and the rule above decides it.
  - Evidence, the real recorded hour of 17 November 2026 21:00Z (adsb.lol), 20 km against 100 km: row-frames held
    to the cap 6,266 to 55; alerts (pair and start) 103,320 to 104,256 (+0.9 %, 1,079 new and 143 lost
    because an alert's start moved); 509 more distinct pairs ever alerted and none lost; alerts open at
    once p50 457 to 461, p99 530 to 554; the grid work of a cycle p50 413,581 to 414,313 (+0.2 %); the
    pair candidates of a cycle p50 12,206 to 12,209.
  - The limit: a row whose radius is over 100 km is still held to 100 km and counted (`r95_clamped`): 55
    row-frames of that hour, the largest 144 km. A radius exactly at the cap is not.
  - The mark: a row held to the cap carries `F_R95_CLAMPED` in the row the cycle holds, `ca_clamped` lists
    those addresses (the count is `r95_clamped`, one per row-frame), and the scope shows `RCAP` in the tags
    of that aircraft's data block, as it shows `CI` for a suppressed pair. The mark is no part of an
    alert's flags or an altitude-loss event, so no alert changes.
- **OA-CA-005** The vertical minimum is widened by a named constant (100 ft) for each aircraft whose
  track is coasting or uncertain; the alert carries the coasting, uncertain, radar-only and
  identity-unconfirmed flags of either track.
- **OA-CA-006** A pair with an altitude unknown on either track is tested horizontally only and its alert
  carries `ALT_UNKNOWN`; a pair that is horizontally clear stays clear; an unknown altitude never removes
  a conflict (rule 4).
- **OA-CA-007** A track that had a known altitude and has none raises one `ALTITUDE_LOST` event, once per
  loss and again only after the altitude has returned and gone; the event log is bounded, counts what it
  loses and degrades the net.
- **OA-CA-008** The horizontal minimum of a pair is the largest of three: at each aircraft's own position and
  altitude, and at the midpoint of the pair and their mean altitude; so is the vertical minimum, by itself. The
  minima at a place are those of the first configured volume whose area holds the position and whose altitude band
  holds the altitude; a place outside every volume has those of the required default volume; with an unknown altitude
  the larger horizontal and the larger vertical minimum among the volumes whose area holds the position AND the default
  volume apply, so an unknown altitude never gets a smaller minimum than any known altitude at that place. An aircraft
  whose altitude is unknown is looked up so at its own position, and the midpoint is when either is. An area is a
  latitude and longitude box or an `oa-safety` polygon. The minima of the positions and altitudes now hold for the
  whole look-ahead, and where the pair will be at larger ones, those hold there too (OA-CA-070).
  - **Source.** FAA JO 7110.65BB para 5-5-4 allows 3 miles within the facility's 3 NM separation area, so both aircraft
    have to be in it. A pair at 10,300 and 9,500 ft over an area up to 10,000 ft has its midpoint in the area and one
    aircraft out of it: 5 NM.
  - **Source, vertical.** FAA JO 7110.65BB para 4-5-1 gives the minima "between altitudes": "a. Up to and including FL 410 -
    1,000 feet", "b. Apply 2,000 feet at or above FL 290 between non-RVSM aircraft and all other aircraft at or above FL
    290" and "c. Above FL 410 - 2,000 feet", with two exceptions (4,000 ft from a supersonic aircraft above FL 450 in
    oceanic airspace, 5,000 ft between military aircraft above FL 600). In TBL 4-5-1 the first level above FL 410 is FL
    430, outside altitude reservations and refueling. Para 5-5-5a asks that "the applicable separation minima is maintained at all times".
  - **Our own choice.** The paragraph does not say which minimum holds between an aircraft at or below FL 410 and one above
    it. We read a as covering only a pair of which both are up to and including FL 410, so the pair at 41,500 and 40,300 ft is
    judged at 2,000 ft. The EUROCONTROL reference system (Guidelines for STCA, Part III, 2.6) chooses the other way, 2,000 ft when
    "both aircraft are above UpperSeparationFlightLevel". The midpoint's lookup stays beside the aircraft's own, so a larger
    minimum between two aircraft, where neither is, holds too.
  - **The level in a preset.** The engine holds no flight level of its own: the two minima are a preset's volumes, and an
    aircraft is above the level when its altitude is in the band of the upper volume. An aircraft level at FL 410 reads a
    little over 41,000 ft at times, and a band from 41,001 ft gives it 2,000 ft from one at FL 400 while it does. The same
    EUROCONTROL text (3.2) sets its level at 41,300 ft "to allow some tolerance for normal mode C fluctuation". Where the band
    starts is the facility's. We recommend 41,300 ft. The cost is that an aircraft truly between 41,001 and 41,299 ft is judged at
    1,000 ft. A session with no preset has no 2,000 ft at any altitude, in conflict alert or in the probe.
  - **Climbing and descending aircraft.** Each cycle uses the aircraft's altitude of that cycle: one climbing through the
    level is given 2,000 ft from the cycle it is in the upper volume, and one descending keeps it until it has left. A
    loss predicted above the level is judged at 2,000 ft before that (OA-CA-070).
  - **Measured.** `regional-nuisance`, before and after the vertical minimum followed both aircraft, on the hour of public ADS-B of
    OA-REG-084 with the synthetic preset and a 2,000 ft volume above FL 410. Volume from 41,001 ft: 127,112 alerts before
    and 127,155 after, none lost or later, 179 a median of 1 s earlier. Of the 43 added, 7 are of two level aircraft (under
    500 ft/min), 33 have one climbing or descending, 3 have no recorded rate. Climbing pairs are added because the 2,000 ft goes by
    where the upper aircraft is now, not by where the two will be. Of the 33, 26 last under 3 s, the longest 35 s,
    and none came near a loss: the two are 6,000 to 35,000 ft apart and a rate is unknown to the tracker, so the test at the
    range of rates reaches 2,000 ft where it did not reach 1,000. Four of the 7 are an aircraft at FL 390 and one at FL 410 reading
    a little over 41,000 ft, 1,925 to 2,038 ft apart, for 0, 17, 42 and 248 s. Volume from 41,300 ft: 127,112 and 127,148, and
    those four are not among the 36 added (3 level, 31 climbing, 2 without a rate). No added alert
    with recorded altitudes is of a pair 1,000 to 1,900 ft apart, so the hour holds no example of the fault itself. On the committed excerpt of 5 minutes: 526 and 526.
  - **Aircraft not approved for RVSM** (subparagraph b). A pair of which one is not approved, and neither is below FL 290
    where it is or is predicted to be, has at least 2,000 ft, in conflict alert and in the probe, whatever the volumes give.
    It only raises. FL 290 is judged from 28,700 ft of pressure altitude, the 300 ft the 41,300 ft rule above allows on
    its side, so an aircraft level at FL 290 that reads a little low is held and one level at FL 280 gets nothing; an
    unknown altitude counts as not below, and an altitude some seconds old as moved up by what its age allows (OA-CA-064,
    OA-CA-065). An aircraft is **not
    approved** only when its center states an equipment suffix that states no RVSM: of JO 7110.65BB TBL 2-3-10 (the edition
    with changes 1 to 3), H, O, W, Z and L state RVSM and X, T, U, D, B, A, M, N, P, Y, C, I, V, S and G state none. With no
    suffix, another value, or no plan, the aircraft is **unknown** and judged as before: in one hour of the 17 December 2026
    center feed at two centers, more than half of the flights assigned FL 290 or above had no suffix stated, 2,000 ft for each
    would fill the scope, and none of the rest stated one without RVSM. The run report counts the rows at or above FL 290
    that conflict alert judged as unknown.
  - **Where the statement comes from.** It belongs to the flight (`aircraftDescription equipmentQualifier`), and a track
    takes what the flight it is joined to states, which can be nothing. A later suffix in neither list, or a description
    that gives the aircraft type with no suffix, makes the flight unknown again. A track that loses its plan and has no
    other keeps what was stated, until the track ends; conflict alert has it from the frame after the join, the probe by
    the flight's own plan.
  - **Limits.** A track whose plan was never joined to it is unknown. A statement does not follow a track that is given
    another address. The two exceptions of c are not applied.
  - **Tests.** In `crates/oa-ca/tests/ca.rs`:
    `a_pair_with_one_aircraft_over_the_ceiling_of_the_three_mile_area_is_judged_at_five`,
    `a_pair_with_one_aircraft_under_the_floor_of_the_three_mile_area_is_judged_at_five`,
    `a_pair_with_one_aircraft_in_a_five_mile_volume_is_judged_at_five_though_its_midpoint_is_not`,
    `a_descent_through_the_ceiling_is_held_at_five_until_the_aircraft_is_in_the_area`,
    `an_aircraft_of_unknown_altitude_has_the_largest_minimum_of_where_it_is`,
    `the_scan_finds_a_pair_that_only_one_aircrafts_own_minimum_holds`,
    `a_pair_with_one_aircraft_above_fl_410_is_judged_at_two_thousand_feet`,
    `the_vertical_minimum_of_a_place_only_one_aircraft_is_in_holds_for_the_pair`,
    `a_climb_away_through_fl_410_is_judged_at_two_thousand_feet_a_look_ahead_before_the_level`; against the oracle,
    `the_minimum_of_a_pair_equals_the_oracles_over_overlapping_volumes_and_bands` (`crates/oa-ca/src/cycle_equiv.rs`).
    For RVSM, `a_pair_at_fl290_with_an_aircraft_not_approved_is_held_to_2000_feet`,
    `the_larger_minimum_is_looked_for_where_a_climb_will_be`, `an_aged_altitude_counts_as_moved_up_to_fl_290`,
    `an_unapproved_aircraft_level_at_fl290_reading_25_feet_low_is_held_to_2000_feet`,
    `a_low_pair_with_an_unapproved_aircraft_takes_no_look_ahead_work`,
    `a_low_pair_with_an_unapproved_aircraft_does_not_cost_another_pair_its_alert` (`crates/oa-ca/src/read_tests.rs`)
    and `the_probe_holds_the_same_pair_to_2000_feet`
    (`crates/oa-ca/src/rvsm_tests.rs`; `crates/oa-ca/tests/rvsm.rs`), `a_statement_is_held_until_the_track_ends`
    (`tools/oa-regional-session/src/surveillance/ca_rows.rs`), and end to end
    `a_flight_not_approved_for_rvsm_alerts_1500_feet_from_another_above_fl290` and
    `a_plan_that_no_longer_states_rvsm_takes_the_2000_feet_from_its_track`
    (`tools/oa-regional-session/tests/conflict_probe.rs`).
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
  - **Grid scan work.** The grid scan charges one unit for each run of consecutive cells it searches
    and one for each track it meets, never one per empty cell, so its work is never more than a
    cell-by-cell scan's.
  - **Search widths.** The 32 tracks of widest reach (look-ahead time times speed, plus the 95% radius)
    are searched with the widest speed and radius of all tracks. Every other track is searched with the
    widest speed and radius among those other tracks only.
  - **Same pairs.** Each pair is found exactly once: by the fast track when only one of the two is among
    the 32, otherwise by the lower track number. The scan finds the same pairs as a cell-by-cell scan.
    The order it finds them in decides nothing, because the candidate table and the evaluation order
    are total orders.
  - **Out of work.** When the scan runs out of work, every pair with a track it did not reach is left
    to the alerts it keeps alive, as before.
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
- **OA-CA-017** A pair with both altitudes known and a vertical rate unknown on either track is counted and its alert
  carries `RATE_UNKNOWN`; the rate is not assumed level, and the pair is tested vertically against the bound of
  OA-CA-064.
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
  - **Which pair an area hides.** An area inhibit hides the alert of a pair only while that one inhibit holds all three of
    each aircraft, at its own position and altitude, and the midpoint of the pair at their mean altitude, each by OA-SAF-009. A pair with one
    aircraft out of the area or its band is alerted, and so is one whose two aircraft are each in an inhibit of their own.
  - **Where the pair will meet.** Unless the pair is in loss now, that same inhibit must also hold the two aircraft and the midpoint at the
    start of the predicted loss: each aircraft moved along its velocity to that time, at its altitude moved by its rate. An unknown
    rate gives a range of altitudes then (OA-CA-064), and the band must hold the whole of it. The time since the altitude was reported is not
    added to that range, though the prediction allows for it: 5 s at 10,000 ft/min is about 830 ft, by which an area can hide a pair that might be out of its band. So a conflict predicted past the area's
    edge, or above or below its band, is shown while both aircraft are still inside.
  - **A coasting pair.** A coasting or uncertain track adds 100 ft to the vertical limit (OA-CA-005), which makes the predicted
    loss sooner, so nearer. The same inhibit must then also hold the pair at the start of the loss predicted without the allowance, and,
    when both tracks add it, of the loss predicted with one track's 100 ft: each that finds the pair in conflict and is not now. So
    in any one cycle coasting does not make an inhibit hold a pair it would not hold with less of the allowance. A pair one inhibit holds now
    whose losses none holds all of, where one holds at least one of them or the loss is now, counts as one an area has hidden and let go, from its
    first cycle in conflict: the 60 s below run before an area hides it.
  - **A pair that will be where more separation applies.** A pair can be lost sooner by the minima of the place it will be at than by those of
    where it is now (OA-CA-070). The same inhibit must then hold the pair at the start of both losses, for each of the losses with less of the
    coast allowance too, so it hides no pair it would show by the minima of now.
  - **What this costs.** On the hour of the measurement below, against a rule that asks for the loss of the whole allowance alone:
    - Alerts stay shown inside an area. Every cycle in conflict in which no area holds every loss begins the 60 s again, so a pair that
      coasts again and again near an area's edge has no limit. Without radar 22,127 s of alert are added (0.4 %) in 2,159 stretches: median
      4 s, 19 over 60 s, longest 125 s.
    - Coasting can end up to 2 s early the 3 s an alert stays shown after its last conflict (OA-CA-076). The pair is shown and no area holds
      it; in the next cycle both aircraft are in the area and the pair is in conflict only by the allowance, so the area holds it for the first
      time and hides it. Without the coasting it would be out of conflict and shown for the rest of the 3 s. With radar, against a session whose
      tracks do not coast by the age of their last ADS-B report (OA-REG-098), 76 of 300,101 stretches of alert lose 112 s in all. 20 of the 76
      are shown again after it, and 18 of those sound again. That this is the cause of all 76 is by reading.
  - **Hiding again.** An area hides an alert the first time it holds the pair. An alert it has hidden is shown at the first cycle
    it does not hold the pair, and is then hidden again only when 60 s have passed since the last cycle no area held it
    (`AREA_REHIDE_S`), by the same area or another. A cycle whose pair is not in conflict is not looked up. While the alert is held but
    shown no suppression receipt is written. The wait is the alert's own: a new alert of the pair begins without it.
  - **How the 60 s was chosen.** On the hour of public ADS-B of OA-REG-084, 19,582 stretches of level flight (2,551 hours) read two adjacent
    altitudes, 25 or 100 ft apart, by turns. With an inhibit's ceiling at the lower one and no wait, an alert would be shown again
    52,423 times. With a wait of 36 s, 25,511 times; of 60 s, 20,270; of 180 s, 16,884, near the one a stretch no wait removes. 60 s takes away nine
    tenths of what 180 s does, and three quarters of the returns to the higher reading come within 57 s. The cost is an alert
    shown for up to 60 s after the pair is back inside, 12 % of the time of those stretches.
  - **Source.** FAA JO 7110.65BB para 5-14-6c2: "The inhibit function must only be used to inhibit the display of CA for
    aircraft routinely engaged in operations where approved separation criteria do not apply." JO 7210.3EE para 8-2-4b lets
    a facility manager "inhibit the display of CA at specified sectors and within ERAM Aircraft Alert Volumes (AAVs)".
    Neither says how a pair with one aircraft in the volume is taken.
  - **Our own choice.** All three, as the group suppression asks for both members (OA-SAF-022): an aircraft out of the area is
    not one of those engaged in what goes on in it. EUROCONTROL's test scenario of an aircraft leaving an exclusion region (Guidelines
    for STCA, Part III, 7.12) expects the alert "on the first cycle that the aircraft emerges", so its reference system
    withholds the alert of a pair with one aircraft in the region; ours does not.
  - **Measured.** `regional-nuisance --ca-inhibit` on the same hour, with 60 areas of our own: a box of 1 degree by 1.2 about each of the 30 airports
    of OA-REG-084, from 0 to 10,000 ft and from 23,000 to 35,000. Of 126,974 alerts 20,746 are hidden for their whole life, an alert is shown
    again after an area hid it 17,050 times, and 99,998 alerts sound. With only the loss of the whole allowance asked for, 20,962, 17,055 and 99,800.
    The parts of the rule were chosen on an earlier run of the same hour (127,148 alerts). Hidden for their whole life there:
    37,987 when an area is asked for the present places only, 20,962 when for the loss of the whole allowance too. Of the 16,225 of these that ended
    in the hour, 976 are of pairs that lost separation in the recorded reports, 1,763 of pairs that came near it, 11,333 nuisance and 2,153 not
    verifiable. 14,466 of them have a rate unknown to the tracker, and only 1,759 known rates. An alert is shown again after an area hid it 6,921
    times under the first rule, 40,058 under the second with no wait, since a predicted place moves more than an aircraft does, and 17,055 with the wait of 60 s.
    Alerts that sound: 83,242 and, with the second rule and the wait, 99,972.
  - **Tests.** In `crates/oa-ca/tests/ca.rs`: `an_area_inhibit_hides_a_pair_only_when_it_holds_both_aircraft_and_the_midpoint`,
    `an_area_inhibit_hides_a_predicted_conflict_only_when_the_loss_is_in_it_too` and
    `an_aircraft_reading_an_inhibits_ceiling_by_turns_does_not_hide_and_show_its_alert_by_turns`. In `crates/oa-net-state/src/inhibit.rs`:
    `an_area_inhibition_hides_no_pair_with_an_aircraft_or_the_midpoint_out_of_it`. Against an oracle whose rule is written apart:
    `the_cycle_equals_the_oracle_over_generated_traffic` (`crates/oa-ca/src/cycle_equiv.rs`), which says what the two share.
- **OA-CA-036** The adaptation API issues and verifies a v3 package bound to an independent manifest pin
  and a CA preset component. The shared core parser checks the schema and facility and returns typed volumes
  and alert-control policy. A regional session started from an issued package parses the package's preset
  for the package's facility and runs conflict alert on its default volume and ordered volumes
  (`ca_preset_apply`). A package without a preset, a preset for another facility, or a preset that fails
  parsing or the volume checks refuses startup; there is no fallback to development settings. The preset
  carries no look-ahead or hysteresis, so those stay at the session values (120 s, 120 s). Its
  alert-control policy limits operator suppressions and inhibits (OA-CA-060). The run
  settings record the volumes and look-ahead in use, `CA_source` (`preset` or `development`) and, for a
  preset, its SHA-256.
- **OA-CA-060** Operators suppress a conflict alert pair or group, inhibit an area, or remove
  either only by a command naming a principal with the operate or configure role and a reason. The command is in the audit log before it takes effect, and one outside the
  preset's limits is refused and logged. While a control is in force or ended in the last 60 s, the
  strip shows `CA SUPPRESSIONS a INHIBITS b ENDED c`. The console suppresses one pair by OA-CA-061 and
  has commands for the rest by OA-CA-062.
- **OA-CA-061** From the console, `CA_SUPPRESS <address>` suppresses the open conflict alert between
  the selected flight and the named one, and `CA_RESTORE <number>` ends it. Both go through the
  command of OA-CA-060, with the position as principal.
  - **Scope.** It covers that one alert. A later alert between the same two aircraft is a new one and
    is shown.
  - **Mark.** Both data blocks carry `CI`, at every block detail, while the suppression is in force and
    its alert is open.
  - **End.** It ends after 120 s or the facility preset's maximum if shorter, when the aircraft part,
    or when a track of the pair is lost. Each such end is on the audit chain once, under the principal
    that entered it, with its reason (EXPIRED, ALERT CLOSED or TRACK LOST). The 120 s is a placeholder:
    FAA JO 7110.65BB ties the suppression to a specific alert and gives no duration.
  - **End record not written.** The alert is shown again on time and the session goes on. The record is
    tried again every frame until it is on the chain, and the strip shows `ALERT END NOT AUDITED n`
    from the next frame. A record that can no longer be held is counted in n. On a full row a lost
    alerting track comes before this text.
- **OA-CA-062** The console takes a group suppression, a conflict alert area inhibit, the three terrain warning inhibits (one adapted volume, one aircraft, the whole function) and
  the removal of any control. Each command names a principal, the role claimed and a reason of 1 to 32 characters,
  and goes through the session input log.
  - **Role.** A claimed role that is not the registry's is refused, audited as refused, and creates nothing.
  - **Removal.** It names the kind (`pair`, `group`, `area`, `terrain`, `terrain-aircraft`, `terrain-all`, `emergency`) and the number. The wrong kind is refused and the actual kind is named.
    A terrain inhibit can be removed at any time by a principal that may acknowledge alerts, whoever made it: removing one restores alerts.
  - **Source.** JO 7110.65BB 5-13-2 and 5-14-7, JO 7210.3EE 12-6-7 and EUROCONTROL MSAW-14 and MSAW-15, read on 7 December 2026. The rule below is theirs, not an Avila Labs value.
  - **Terrain inhibit, aircraft.** `TERRAIN_INHIBIT_AIRCRAFT <principal> <role> <address> <case> <reason>`, the case one of `VFR` (a VFR flight, or one that cancelled IFR, that has not asked for alerts), `IFR_CANCELLED` or `BELOW_MIN_KNOWN` (a flight known to fly below the minimum altitude, a low-level military route for one). No other case is taken. It counts as acknowledging the alert. It ends by itself, once, with a record on the audit chain under the principal that made it (reason `TRACK DROPPED` or `STATUS ENDED`), when the aircraft's track is no longer held or when the flight's active status ends: a flight with a plan active or departed whose plan is then no longer either. A flight the table holds no plan for has no status to end, and one that was not active when the inhibit was made (a cancelled clearance) ends by its track only. An aircraft holds one inhibit.
  - **Terrain inhibit, volume.** `TERRAIN_INHIBIT <principal> <role> <volume> <reason>` names a volume by the number the facility adapted it under in the file of `--terrain-volumes` (`volume <id> <low ft> <high ft> <area>` lines, checked as an inhibit area is). The command carries no polygon and no duration, and no console command makes a volume (MSAW-14, 12-6-7d2). A number the facility did not adapt is refused and audited; a volume holds one inhibit.
  - **Terrain inhibit, whole function.** `TERRAIN_INHIBIT_ALL <principal> <role> <reason>` is the facility manager's: the registry role of the principal must be configure (JO 7210.3EE 12-6-7a). Any other role is refused, audited as refused with the role named, and creates nothing.
  - **No clock limit.** No source sets a duration for a terrain inhibit, so none is set: a terrain inhibit has no end time, the session's policy gives the terrain net no limit (`NO_DURATION_LIMIT`), and the scope labels a volume `MSAW NO END BY <principal>: <reason>`. A conflict alert inhibit keeps the preset's limit. The console asks for no confirmation again.
  - **Published.** Every terrain inhibit is in the frame every position is given (`terrain_inhibits`): its number, the volume, aircraft with case, or function it covers, the principal and the reason; the net's line on the scope counts them and reads inhibited.
  - **Input log and replay.** Each command is a record of the session input log, and the digest of the volume file is the first record of a session given one. A replay given no volume file, or another, is refused by name at that record.
  - **Length.** The conflict alert command lines (`CA_GROUP`, `CA_INHIBIT`, `CA_REMOVE`) may be 1,024 bytes. Every other action line, the terrain commands among them, keeps 128.

- **OA-CA-063** Conflict alert runs with a look-ahead of 120 s and a hysteresis of 120 s (the hold of OA-CA-076) on every profile and
  every preset; a preset carries neither. A pair is in conflict in a cycle when its predicted loss of
  separation lies within the 120 s. An alert opens in the first cycle in which its pair is in conflict, at once:
  there is no confirmation time before it is presented. It closes in the first cycle that is 120 s or more after
  the last cycle in which its pair was in conflict, and not before, and not in a cycle in which the pair is in
  conflict again. A pair in conflict again in that cycle or any before it continues the alert; in a later cycle
  it is a new alert, and nothing joins two alerts of a pair across a longer gap. The alert's end is its last
  cycle in conflict, not the cycle that closed it. Nothing in the code limits how soon a new alert for a pair may
  follow the end of its last one. The values are pinned in
  `every_profile_and_preset_runs_conflict_alert_with_the_120_s_hold_and_120_s_look_ahead`
  (`tools/oa-regional-session/src/surveillance.rs`) and the closing cycle in
  `the_3_s_hysteresis_closes_in_the_cycle_3_s_after_the_last_conflict_and_a_return_in_it_continues`
  (`crates/oa-ca/tests/ca.rs`, run there with a hysteresis of 3 s; the core takes any value, the session sets 120 s).
  - Measured on recorded traffic (a measurement, not a limit; OA-REG-084, run 47616363464 of
    `.github/workflows/measure.yml` on commit ae22ea4). The traffic is the public adsb.lol hour of 17 November
    2026, 21:00 to 22:00 UTC (`validation/real-hour`): 4,144,535 reports of 15,139 aircraft, one report in 13 s
    per aircraft on average. Conflict alert ran on a synthetic preset, 5 NM and 1,000 ft everywhere and 3 NM and
    1,000 ft below 10,000 ft near 30 airports (reference points of FAA NASR `APT_BASE.csv`, cycle effective 29
    October 2026), which is not an FAA adaptation. It raised 446,446 alerts, 2,948 an hour per 100 aircraft, from
    123,929 pairs (one pair had 50). Each alert is judged on the recorded reports of its two aircraft,
    interpolated between reports no more than 30 s apart, from its first cycle to 120 s after it cleared,
    against the minima of the volume at the pair's midpoint. Loss: distance and altitude difference both under
    the minima at some second, 45,803 alerts (10.3 %). Near: not loss, both under 1.5 times the minima, 59,369
    (13.3 %). Unverifiable: no second with both positions and both altitudes, 32,370 (7.3 %). Nuisance: all
    others, 308,904 (69.2 %). By duration from first to last cycle in conflict, 133,190 alerts (29.8 %) lasted
    under 3 s, and the median is 7 s, the 90th percentile 63 s and the 99th 240 s. 308,246 (69.0 %) began within
    120 s of the clearing of the previous alert of the same pair. The classes use the nominal minima; the code's
    own limit adds both tracks' 95 % radii (a median of 9,606 m for the nuisance alerts). Terrain warning ran
    with the synthetic flat 500 ft floor, which exists only between 40 and 42 degrees north and 88 and 86
    degrees west. It raised 846 warnings, 5.59 an hour per 100 aircraft: 347 (41.0 %) with the recorded altitude
    below the floor at some second from the first cycle to 60 s after it cleared, 483 (57.1 %) without, and 16
    with no recorded position in the box; 145 lasted under 3 s and 509 began within 120 s of the clearing of the
    previous warning for the same aircraft.
  - Where the nuisance share comes from, on the same run. Coasting: the tracker flags a track coasting when its
    newest update is older than 3 expected intervals, and the expected interval is 1 s. The recorded reports of
    an aircraft are 1 s or less apart in 27 % of gaps and 15 s or more apart in 14 %; 64.0 % of the time between
    reports is more than 3 s after the last one, and the tracks were coasting in 64.4 % of track-frames (16.7
    M of 26.0 M), so the coasting is the report gaps. Rate unknown: a track's vertical rate counts as known only
    when its standard deviation is 5 ft/s or less. 81.5 % of the reports carry a vertical rate and 99.6 % an
    altitude, and the conflict alert read the rate as unknown in 16.7 % of track-frames. The time more than 21 s
    after the last report, where a rate reported at 2 ft/s grows to 5 ft/s at the climb model's 1 ft^2/s^3,
    is only 2.3 % of the time, so the growth of the rate variance over a gap does not account for the 16.7 %.
    What sets the rest was not isolated in this run (the tracker output carries no rate variance); it is split by
    cause, with the rows held to a margin by the aircraft's own report named apart, in OA-CA-065. When the
    rate is unknown with a known altitude, the cycle tests the pair on the horizontal alone (`crates/oa-ca/src/cycle.rs`,
    where the rate-unknown flag is set). Of the alerts, 380,053 (85.1 %) carry rate
    unknown at some cycle, and 77.8 % of those are nuisance, against 18.5 % to 39.7 % of the 66,393 that carry
    a known rate. By the recorded altitude difference at the first second: under 1,000 ft, 49,273 alerts (18.6
    % nuisance); 1,000 to 3,000 ft, 92,437 (39.0 %); 3,000 to 6,000 ft, 52,055 (93.2 %); 6,000 to 12,000 ft,
    65,527 (99.2 %); 12,000 ft and over, 133,800 (99.98 %). The 199,327 alerts with the aircraft 6,000 ft or
    more apart all carry rate unknown except 6 of them. The shares are the same from the first minute to the
    last half hour (60 % to 70 %), so the start of the run is not the cause. Pairs with either aircraft last
    reported on code 1200 are 176,281 alerts (64.7 % nuisance); pairs both at or below 3,000 ft barometric, 74,930
    (21.6 %); pairs with the midpoint in a terminal volume, 100,840 (63.2 %); one or more of the three, 233,283
    (63.2 %); none of them, 213,163 (75.8 %). The altitude is barometric, not above ground, and no inhibit is
    applied. Three examples from 600 s into the run, each carrying rate unknown, nuisance class, with the
    recorded aircraft within 9,260 m and 6,000 ft or more apart, as address pairs, first cycle Unix seconds,
    recorded distance and altitude difference: 4caffb and a7b7c5 at 1794949800 (2,305
    m, 8,442 ft); a01ec0 and a2af3e at 1794949800 (4,318 m, 21,175 ft); a04b92 and a4bf48 at 1794949800 (9,027
    m, 30,325 ft).
  - The 2008 FAA study found 62 % of en route conflict alerts and 91 % of en route MSAW alerts unnecessary. The
    classes above are not comparable to it. The repository does not hold the study's rules for calling an alert
    unnecessary, so no mapping to it was made. What is known is how these classes differ in what they can see. They
    judge geometry on recorded ADS-B reports, which have no controller action, no separation assured by other means
    and no flight rules, so they cannot reproduce a judgement of unnecessary. The traffic is the whole conterminous
    US, including pattern, helicopter and military traffic near airports, and not an en route centre's. The
    minima are a synthetic preset. The terrain floor covers one box of 2 by 2 degrees at a flat 500 ft, so the
    terrain figures say nothing of nationwide terrain, obstacle or minimum vectoring altitude data. The table is a
    first measurement of this code on recorded traffic.
- **OA-CA-070** A pair is judged at a horizontal minimum below 5 NM only when both tracks are eligible for it. The
  minimum of a pair is that of OA-CA-008, the largest at either track's own position and altitude and at the midpoint, raised
  to 5 NM when it is below 5 NM and either track is not eligible; it is never lowered, and a minimum of 5 NM or more is not
  touched. It is taken where the two tracks are at the cycle's time, by the tracker's positions and altitudes, and where they
  will be in the look-ahead (below). This holds for every volume of a configuration from a
  preset, the default included, whatever the value: 3 NM, 4 NM or less. The built-in development settings of a session
  with no preset are exempt: their 1,300 m minimum is not an FAA minimum, and it is neither raised nor marked. The
  candidate scan radius is at least 5 NM whenever this rule applies to any minimum; under the development settings it is
  that of their own minima.
  Every session under a preset with a minimum below 5 NM, the console's included, writes its separation settings to the input
  log, the default when none are given (OA-CA-091). A replay of a log without that record under such a preset, which is one
  from an earlier build, says first that the present rule is used and that what that build recorded may differ; a log with the
  record says nothing of it. The log holds no radar feed state and, without the radar fusion, no radar plot, so a replay
  cannot make a track eligible by radar as the run did: it holds such a pair at 5 NM. What a replay says of the vertical
  minimum and of area inhibits is OA-REG-136, by a record of its own. Under such a preset the settings
  record's evidence, in the live run and in every replay, says so (`SEPARATION ELIGIBILITY BY RADAR NOT IN THIS LOG`).
  - **Source.** FAA JO 7110.65BB para 5-5-4 (read on faa.gov, HTML, December 2026): in ERAM, 5 miles below FL 600 and
    3 miles up to and including FL 230 only where all of these are met: within the facility's 3 NM separation area; within
    40 NM of the preferred radar, or 60 NM when using an MSSR, or in track-based display mode; the preferred sensor and/or
    ADS-B is providing reliable targets; the area is facility-defined and displayable on the video map; and the aircraft
    are displayed with the 3 NM target symbol. For STARS Fusion, 3 miles with the fusion target symbol and 5 miles
    when ISR is displayed in the data block; single sensor ASR 3 miles under 40 miles from the antenna, 5 miles at 40 or
    more, and single sensor MSSR 3 miles under 60 miles; STARS multi-sensor mode 5 miles. JO 7210.3EE para 3-6-2: targets from WAM may not be used for
    3 mile separation in the En Route Automation System; para 3-6-7: multi-sensor mode does not support 3 NM separation.
    The text quoted in the repository is limited to short phrases; the editions were those the pages named when read.
  - **The area.** A minimum below 5 NM can apply inside any listed volume below 5 NM, taken at the track's position, and,
    when the default volume is below 5 NM, everywhere, because the default covers every place no listed volume takes
    (`oa_ca::in_reduced_position`). The separation mode is in use when any volume, the default included, is below 5 NM
    (`oa_ca::has_reduced_minimum`; never under the development settings). One adaptation definition serves the alert and the display.
  - **A minimum below 5 NM is earned.** While the mode is in use every track that is not eligible carries
    `F_SEP_INELIGIBLE`: one outside every such area or with no usable altitude too. An eligible track is so by its position
    alone, whatever the volume's band, and one above or below the band has the minimum of its own altitude in its pairs
    (OA-CA-008). A track where a minimum below 5 NM
    can apply, by its position alone, is counted as ISR and, where there is room, tagged (OA-DSP-140, OA-DSP-181), one with no usable altitude
    too. With no minimum below 5 NM nothing is marked.
  - **Eligibility.** A track where a minimum below 5 NM can apply is eligible when it is at or below FL 230 by an altitude
    that is fresh, its key is an aircraft address, and a radar or direct ADS-B (OA-CA-090) makes it so. The altitude is
    fresh when a report with a barometric altitude was applied to the track's filter no longer ago than the evidence that
    makes it eligible may be (2 scans of that radar and at most 24 s; 6 s for ADS-B); a track whose altitude is of unknown age is not
    eligible. Without the fusion a radar plot is applied to no filter and renews no altitude. A radar does when: its feed is up (the feed state of `radar_input`); its
    latest plot applied to the track is no more than 2 of its scans old, and no more than 24 s (OA-CA-092), by the plot's own time and not its receipt; it has a run
    (OA-CA-092); and both that plot's measured position and the track's position are inside the radar's limit: less than 40 NM
    (60 NM for a radar named MSSR, OA-CA-089; geodesic distance on the WGS-84 ellipsoid; 5-5-4 says "less than", so exactly
    40 NM is not eligible). The radars are judged one by one, so a track in the overlap of an MSSR and another radar stays
    eligible by the MSSR whichever radar's plot came last. Our own choice: the orders name "the preferred radar" and the session
    does not know which radar is preferred, so any radar that meets every condition suffices. Eligibility is judged on the
    position alone: a track inside the area of any volume below 5 NM, whatever that volume's altitude band, takes these tests,
    and above FL 230 it is not eligible. No report of any other kind, WAM included (OA-CA-093), is a basis.
  - **Evidence is what the tracker applied to the track.** The mode takes one kind of record (`oa_track::applied`): a report
    applied to a track's filter, with its source (a radar or ADS-B), its own time, its measured position and whether it met the
    quality bar; and the start or restart of a filter, after which what was applied before is another filter's and is dropped. A
    restart is any path by which the filter begins again: a resync, an initialisation refused or expired, a move of the address
    not confirmed, restarted for altitude or rolled back, a track ended and created again. A step of the tracker's clock drops
    all the evidence. With the radar fusion the fusion keeps the record, in the order applied, and attributes a radar plot only
    to the track of the plot's own address (a plot with no address, or held by the fusion, or refused, is evidence of nothing);
    the record holds 32,768 changes a frame, and if one does not fit all evidence is dropped. Without the fusion the tracker takes
    ADS-B in the session, which reads what the report did from the tracker's counters, and no tracker takes radar plots, so the
    mode applies them: a plot goes to the track of its address when the track is, at the plot's time, within 1 NM of the plot's
    position (`PLOT_GATE_M`, ours) and, if the plot has an altitude, within the tracker's vertical gate of it
    (`ALT_GATE_SIGMAS` standard deviations, OA-TRK-007; a track with no altitude does not agree with a plot that has one). With the fusion a report or plot the fusion drops as late (OA-TRK-088) is applied to nothing
    and is no evidence. The one thing read from the input side is a direct report below the bar, which ends its
    address's ADS-B run whether or not the tracker took it; it can only take eligibility away.
  - **The records** are by aircraft address, in flat tables sorted by address, reserved once at the session's track capacity, and not at all under a preset with no minimum below 5 NM, where nothing is taken into them,
    (`max_tracks` of the surveillance profile: 32 in the default profile, `MAX_OFFLINE_TRACKS` = 12,288 in the offline
    profiles), written over at the start with the other reserved tables, and never grown. A plot of an address that does not fit
    is counted (`unrecorded`) and the track is not eligible. The plots a frame hands the mode are held in a buffer of the same
    size (`reports_dropped` counts those that did not fit), and a plot older than two scans of its radar is not kept. Both totals
    are written to the radar frame table as a `D` line whenever either changes. A record is dropped when the tracker no longer
    holds a track of its address (a tentative track is held).
  - **One definition.** The flag ISR of OA-DSP-140 is exactly "where a minimum below 5 NM can apply, and not eligible"; the minimum and the flag
    are read from the same bit, which is held on the session (the records and the verdicts) and is not part of the
    frame or the tracker's rows, so no frame digest moves. The area, the flight-level limit and the range limit have no default
    in `oa-ca`: with no minimum below 5 NM nothing is marked and every pair keeps its volume's minimum. It follows that a
    preset with a minimum below 5 NM has its pairs judged at 5 NM unless both tracks are eligible, and in a session without
    radar plots or declared ADS-B that is every such pair. The built-in development settings (1,300 m, not an FAA minimum)
    are exempt.
  - **Tests.** `the_settings_record_under_a_reduced_preset_says_radar_eligibility_is_not_in_the_log`
    (`operator_log_limit_tests.rs`) and `the_separation_settings_are_logged_said_and_replayed_from_the_log`
    (`tests/separation_session.rs`); the eligibility tests are listed under OA-CA-089 to OA-CA-092.
  - **Not done.** The reliability test of the preferred sensor beyond plots and feed state (the position of a plot against
    the track, a registration check, an equipment ISR trigger); whether a facility's directive narrows the area further; the
    conflict probe's horizontal minimum (9,260 m at every place, OA-REG-073); the nuisance measurement of `scale_nuisance`, which counts 3 NM
    volumes without eligibility. The 60 NM limit of an MSSR is OA-CA-089, ADS-B OA-CA-090, track-based mode OA-CA-091, the scan
    gap OA-CA-092, WAM OA-CA-093 and the tag OA-DSP-181. Each of the others is a hole to revisit after 0.1.0.
  - **The minimum of the place of the loss.** A pair not in loss now is also judged by the minima of where it will be: it is lost at
    the first time in the look-ahead at which it is under the larger of the minima of where it is now and those of OA-CA-008 at the three
    places then, each aircraft moved along its velocity and by its climb rate, horizontal and vertical each by itself. So an alert never begins
    later than by the minima of now, and none is lost. The alert holds the minima its loss is by. A pair in loss now is judged as before.
    - *How it is found* (`crates/oa-ca/src/ahead.rs`). First by the widest minima the preset has; most pairs have no loss by those and are done.
      Else the time of that loss is walked in parts, each by the largest minima of any place in it (`stretch.rs`, which the
      conflict probe uses too, OA-REG-073), so an area crossed inside a part is seen. That only says where a loss can be: over the edge
      where two areas touch, a part is in neither and has the default minima, though every place on the path is in one of them. So a loss is one by the
      minima of the places at a time, looked up as a cycle does when the pair is there. A part that can have a loss is judged at the start of it, which is
      exact, and is halved when there is none there, down to a tenth of a second, which is judged at both ends. After 64 parts what is left is
      looked at every half second.
      A loss is then at most a tenth of a second early, or half a second. A loss that begins and ends inside such a tenth, or half second, is not
      seen ahead: an area, or a gap between two, narrower than about 25 m, or 130 m, at 500 kt. It is seen, as by the minima of now, when the pair is there.
    - *The ceiling.* The work of a cycle for later places is counted: for every place looked up, 32 units and one for each box and each corner
      of a polygon among the volumes the way of the pair comes to. Once 33,554,432 units are spent (`ahead::WORK_MAX`) no further pair is looked
      ahead for; one begun is finished. The pairs come in the order of OA-CA-010, the soonest that can be in loss first, so the order of the
      reports changes nothing. A pair past the ceiling is judged by the minima of now, whole, as if there were no others, and
      if it could have been lost by larger ones it is counted (`not_looked_ahead`), which makes the net degraded as a pair not evaluated does.
      An open alert of such a pair is kept and marked as one not evaluated, and no area inhibit that did not hide it hides it in that cycle, so it does not drop for the ceiling.
    - *Unknown climb rate.* The aircraft can be at any altitude its range of rates reaches (OA-CA-064), so the largest minimum over that range
      counts, but only of altitudes at which the two can be in loss: under the widest vertical minimum apart. With an unknown altitude, every band.
    - *Descents.* No aircraft is taken below sea level, or below where it is now if that is lower: one landing in an area does not leave it by its
      floor. An area that is to hold down to the ground therefore has to start well below zero. Altitudes are barometric: at 1040 hPa an aircraft at sea level reads
      about 720 ft below zero, and one below the area's floor has the default minima. -2,000 ft leaves room for that and for a field below sea level.
    - *Area inhibits* are as in OA-CA-035: an area hides the pair only if it holds the place of this loss, and also that of the loss by the minima of now.
    - *Limits.* For a pair on either side of the antimeridian, and for one above about 84 degrees of latitude, a part's largest minima say
      little, so nearly the whole look-ahead is looked at every half second. Eligibility is that of now but for the range of the radar (OA-CA-089): a
      track whose plots will stop, or that will climb through FL 230 in a volume below 5 NM that goes higher, keeps the minimum of its volume. The look-ahead is flown
      straight. JO 7110.65BB para 5-5-4d4 allows "3 miles increasing to 5 miles or greater" from terminal to en route control on
      diverging courses or behind a faster aircraft: such a pair is alerted.
    - *Once the pair is lost by the minima of now.* An alert that a later place began sooner must not be worse to have than none (`crates/oa-ca/src/standing.rs`).
      **Suppression:** a pair suppression (OA-CA-061) made while the minima of now alone would not have shown the pair's alert, or would no longer have, 3 s after its last
      cycle in conflict by them (OA-CA-076), hides it only until the first cycle in which it is lost by those. The alert ends then, into the log, and a new one begins, which that suppression
      does not cover: it is shown and sounds, and the suppression ends as ALERT CLOSED. One made while the minima of now show the pair hides as it always did.
      **Full table:** where a pair lost by the minima of now finds the open table full and no held alert in it, it takes the place of an alert that is there for a
      later place only, the farthest from its loss, also one kept through a cycle because a row was left out. That one is finished into the log and counted in `open_evicted`, and in `open_dropped`, which degrades the net.
    - *Overload.* Past the ceiling an open alert is kept for as long as larger minima could still make a loss, which is wider than a loss, so under a long overload it
      can stay up longer than by the minima of now alone.
    - *Measured* on a recorded public hour of 127,028 alerts under a preset of 31 volumes (3 NM areas, 2,000 ft above FL 410; look-ahead 120 s):
      61 alerts begin earlier, by 6 s in the median, 18 are new, none is later and none is gone. All 18 new ones are nuisance by the recorded
      reports (the pair did not lose its minima), and those are 46.82 % of all alerts, where they were 46.81 %. In the busiest minute of that hour, drawn, conflict alert takes 5 % longer
      (16.4 ms where it took 15.6 ms) and the whole step no longer beyond its spread.
    - *Measured, the work.* On 10,000 synthetic aircraft for 600 s under the same preset a cycle walks 55 pairs in the median and 101 at most, one of them
      into steps, and spends 12,915 units in the median, 37,353 at the 99th percentile and 46,380 at most; conflict alert takes 25.1 ms in the median
      and 30.1 ms at the 99th percentile there, a quarter of the step with the rule as without.
      The recorded hour has less: 31 pairs in the median and 57 at most, none into steps, and 7,776, 19,152 and 28,899 units.
      The ceiling is 723 times the most of the 10,000. A pair flown along the edge that 32 polygons of 32 corners share takes 3.6 ms and 1.3 million units, and
      the dearest unit of seven such scenes 5.5 ns, so the ceiling is under 0.19 s of a cycle; the last pair begun can add three walks, 11 ms.
    - *Tests.* `a_suppression_made_for_a_later_place_ends_when_the_pair_is_lost_by_the_minima_of_now`,
      `a_suppression_outlives_a_gap_of_the_minima_of_now_as_long_as_the_display_does`, `a_pair_lost_by_the_minima_of_now_takes_the_place_of_one_that_is_not`
      (`crates/oa-ca/src/standing_tests.rs`); `an_alert_suppressed_a_look_ahead_before_is_shown_and_sounds_when_it_would_without_later_places` (`meeting_place.rs`);
      `an_alert_is_kept_through_a_cycle_that_has_no_work_left_to_look_ahead_for_it`,
      `the_work_goes_to_the_pair_that_can_be_lost_soonest_whatever_the_order_of_the_rows`,
      `an_area_does_not_hide_a_shown_alert_for_want_of_a_look_ahead` (`crates/oa-ca/src/ahead_work_tests.rs`); `a_pair_that_goes_from_one_area_into_the_next_that_touches_it_is_not_lost`,
      `a_pair_that_flies_along_a_slanted_edge_inside_its_area_is_not_lost`, `a_pair_that_crosses_an_area_is_lost_where_a_dense_walk_loses_it`, `the_time_to_loss_is_when_the_first_of_the_pair_is_out_of_the_area`,
      `a_descent_to_land_does_not_leave_the_area_and_a_climb_does` (`crates/oa-ca/src/ahead_oracle.rs`);
      `a_pair_that_will_be_under_five_miles_outside_its_three_mile_area_is_alerted_a_look_ahead_before`,
      `a_pair_that_will_climb_into_two_thousand_feet_is_alerted_before_it_is_there` (`tools/oa-regional-session/src/surveillance/tests/separation_tests/meeting_place.rs`).
- **OA-CA-089** The range inside which a track may be separated by 3 NM from its radar is 60 NM for a radar that the site
  table names MSSR and 40 NM for every other radar, including one whose kind the table does not state or does not know. The
  limit is strict, as for 40 NM: a track at exactly 60 NM from an MSSR is not eligible. It changes the range test of OA-CA-070
  and nothing else of it (the plot's position and the track's are both held to the limit); a track nearer than 40 NM is eligible as before, and a track between 40 and 60 NM is eligible only
  by a radar named MSSR, so the change lowers a minimum only for such a track.
  - **A track on its way out.** Conflict alert holds an eligible track at 5 NM from the time it will be out of that range, flown straight:
    its row carries that time, to a tenth of a second and rounded down (`CaTrack::range_ends_ds`), and a pair is lost by 5 NM from the first of the
    two times on (OA-CA-070, the minimum of the place of the loss). Where several radars make the track eligible it is the last of
    theirs. A radar whose range the track would enter on the way is not looked for, so the time can be too early, which holds the pair at 5 NM sooner.
    There is no such time for a track that direct ADS-B makes eligible (OA-CA-090) or in the track-based mode (OA-CA-091). The
    minimum now, the ISR tag and count and the ring do not change. A replay is not changed either: its log holds no radar feed
    state, so no track in it is eligible by a radar (OA-CA-070).
  - **Source.** FAA JO 7110.65BB para 5-5-4a (single sensor ASR): "When less than 40 miles from the antenna - 3 miles" and, at
    5-5-4a3, "For single sensor monopulse secondary surveillance radar (MSSR), when less than 60 miles from the antenna - 3
    miles". ERAM, 5-5-4d3(a): "(1) Within 40 NM of the preferred radar; or (2) Within 60 NM of the preferred radar when using
    an MSSR; or (3) When operating in track-based display mode". MEARTS mosaic, 5-5-4e3(c): "within 40 NM of the sensor or
    within 60 NM of the sensor when using an MSSR". JO 7210.3EE para 8-2-1c3 and c4 (ERAM) give the same two limits.
  - **The table.** A site table may have a last column `kind` (`SITES_HEADER_KIND`, eleven columns; the ten-column table is still
    read, and every radar of it is of no stated kind). The word `mssr` in any case, with blanks around it allowed, names an MSSR;
    every other text and an empty field name no kind. The kind reaches the mode with the table (`SiteView::range_limit_m`). The
    digest that binds a recording to its table is the table's bytes, so a recording of the ten-column table is unchanged.
  - **Our own choice.** Which radar is an MSSR is the table's statement, not inferred: the orders name "monopulse secondary
    surveillance radar (MSSR)" and no document read says how the engine is to know a radar's type, or that a Mode S radar is one
    (the orders do not use the words Mode S for this limit). The kinds `asr`, `arsr`, `psr` and any other word are not given a
    separate limit: the orders give 40 NM for the rest and the table need not name them.
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** A radar wrongly named MSSR gives 3 NM to tracks 40 to 60 NM from it; a radar that is an MSSR and is not
    named keeps 40 NM and holds more tracks at 5 NM, the safe side. The limit is on the distance from the radar the plot came
    from, not from the preferred radar of the facility, which the session does not know.
  - **Tests.** `an_mssr_radar_has_a_60_nm_limit_and_every_other_kind_keeps_40` (40 NM and 60 NM, 1 m either side, both kinds,
    through the geodesic) in `separation_mode.rs`; `the_site_tables_kind_column_names_an_mssr_and_every_other_text_keeps_the_40_nm_limit`
    (the words, the ten-column table, the field counts) in `radar_input_tests.rs`;
    `a_track_flown_straight_out_reaches_the_limit_when_its_distance_says` and
    `an_eligible_track_is_given_the_end_of_the_range_of_the_last_radar_that_makes_it_so` in `separation_range.rs`;
    `a_pair_is_lost_by_five_miles_when_the_first_of_it_is_out_of_range` in `crates/oa-ca/src/ahead_oracle.rs`, whose
    walk of the look-ahead knows the time too; `a_pair_on_its_way_out_of_radar_range_is_alerted_while_both_are_still_eligible`
    (`separation_tests/meeting_place.rs`), a session of two radar-only aircraft, against the same without the minima of a later place.

- **OA-CA-090** ADS-B may make a track eligible for 3 NM only when the host has declared both that the 3 NM areas are validated
  for ADS-B and that its feed labels every report that is not direct ADS-B. An unlabelled row is read as direct (OA-TRK-463), and
  the second declaration is what guards against it: without it ADS-B is never a basis, whatever the first says. With both, a
  track in a 3 NM area is eligible when at least five
  passing direct ADS-B reports have been counted in a row, the latest report is no more than 6 s old by its own time, and no
  report after them has failed the 14 CFR 91.227 bar of OA-TRK-020. A report counts when its time is at least 0.5 s after the
  last one counted, so copies and a burst count once, and a report more than 3 s after the one before starts the run again. Only a
  report the tracker applied to the track's filter counts (OA-CA-070, evidence): one it refused, held by the time gate, rejected
  for its altitude or a jump, or that restarted or resynchronised the filter (two aircraft on one address make it do so) does not,
  and a restart of the filter ends the address's run. A direct report below the bar ends the run even when the tracker did not
  take it, and no report timed at or before it counts afterwards. Only reports of the direct kind count; ADS-R, TIS-B,
  multilateration, WAM and any other kind never do (OA-CA-093). The track is also at or below FL 230 by a fresh altitude, as for a radar. Without
  both of the host's declarations (the default is neither) ADS-B is not a basis. The rule can lower a minimum only for a track
  that a radar would not make eligible, and only when the host made both declarations.
  - **Source.** FAA JO 7110.65BB para 5-5-4d3(b), for ERAM: "The preferred sensor and/or ADS-B is providing reliable targets", with
    the NOTE "ADS-B allows the expanded use of 3 NM separation in approved areas. It is not required for and does not affect the
    use of radar for 3 NM separation." JO 7210.3EE para 8-2-1c NOTE 2: "The Surveillance Services Directorate provides maps to
    facilities depicting the geographic areas and altitudes where ADS-B has been validated for 3 NM separation." JO 7110.65BB
    5-5-4a NOTE 2: "ADS-B and WAM are not selectable sources when in Single Sensor Mode", and 5-5-4c: STARS multi-sensor mode, 5
    miles. Searched in JO 7110.65BB and JO 7210.3EE (the editions in the repository's standards folder): neither names NIC, NACp,
    NUCp or SIL, an accuracy or integrity category, or a certification of ADS-B for 3 NM; "reliable" is the one word.
  - **Our own choice** (every value in this list is ours, none is in an order): the areas are validated when the host says so, by
    `SeparationSettings::adsb_validated` through `regional_set_separation`, for every 3 NM area at once, and the feed labels its
    reports when the host says so, by `SeparationSettings::feed_labels_non_direct`, which the engine cannot check (a second
    declaration is our guard against an unlabelled rebroadcast or multilateration row being read as direct); the session holds no map of
    validated areas and no source gives one in a form it could read; the default is off. "Reliable" is the bar the tracker
    already applies to an ADS-B report (`M_LOW_QUALITY`: NACp at least 8, NIC at least 7, SIL at least 3, version at least 2, none
    unknown, from an ADS-B source), whose numbers are 14 CFR 91.227's (OA-TRK-020) and not a statement of a separation order;
    a report that fails the bar ends the run. A report is fresh for 6 s (`ADSB_FRESH_NS`), a gap is more than 3 s between reports
    (`ADSB_GAP_NS`), five passing reports in a row (`ADSB_RUN_NEEDED`) at least 0.5 s apart (`ADSB_SPACING_NS`) are needed, the
    same after a new address, a gap, a restart or a failing report; a record is kept while its report or the mark of its failure
    is fresh, so an address that returns is new.
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** An area the facility never had validated, declared by a host, gives 3 NM to ADS-B tracks the Surveillance
    Services Directorate has not validated there. A host that declares its feed labelled when it is not lets an unlabelled report
    that is not the aircraft's own, with an accuracy group that passes the bar, count as direct. A report that passes the bar can still be a wrong position (spoofed or faulty):
    the position check of OA-REG-105 marks `POS?` and is not read by this rule (a hole). The 91.227 bar is an equipment minimum;
    the orders may mean more or less by "reliable".
  - **Unlabelled rows.** The kind of a report is the tracker's: a text row with no `KIND` is direct ADS-B by the format
    (OA-TRK-463: direct is the default and is never written), so a row with an accuracy group that passes the bar and no `KIND`
    counts as direct. The text and the input log are not changed; the host's declaration that its feed labels every report that
    is not direct is what guards this. A row with no accuracy group is the UNKNOWN accuracy, which fails the bar, and is never
    a basis (`a_row_with_no_accuracy_is_never_a_basis_for_three_miles`).
  - **Tests.** In `separation_mode.rs`: `adsb_is_a_basis_for_three_miles_only_when_the_areas_are_declared_validated`,
    `adsb_needs_both_the_validated_areas_and_the_labelled_feed`,
    `an_adsb_report_is_fresh_for_six_seconds_and_a_run_needs_five_reports_in_a_row`,
    `a_gap_of_more_than_three_seconds_or_one_report_below_the_bar_starts_the_run_again`,
    `a_report_below_the_bar_ends_the_run_though_the_tracker_never_took_it`, `a_burst_of_adsb_reports_counts_once`,
    `the_adsb_record_never_grows_is_kept_while_fresh_and_counts_what_it_could_not_hold`. In the session
    (`surveillance/tests/separation_tests.rs`): `with_the_areas_validated_a_good_direct_adsb_track_is_eligible_and_the_others_carry_the_isr_mark`,
    `by_default_adsb_alone_is_not_a_basis_and_every_track_in_the_area_carries_the_mark`,
    `either_declaration_alone_leaves_an_adsb_track_at_five_miles`,
    `a_report_the_filter_did_not_take_whole_does_not_count_toward_the_adsb_run`,
    `the_mark_follows_the_reports_as_they_stop_and_resume`. The thresholds of the bar, at NACp 7 and 8, NIC 6 and 7, SIL 2 and 3
    and version 1 and 2: `live_mode_the_bar_limits_are_exact_for_nacp_and_nic` and
    `live_mode_tracks_every_below_bar_report_flagged_with_its_own_noise` (OA-TRK-020, `crates/oa-track/tests/adsb.rs`).

- **OA-CA-091** In track-based display mode the range limit of OA-CA-070 and OA-CA-089 does not apply, and a track is read over
  its sources together: it is eligible when its radar (up, fresh, after no scan gap) or its direct ADS-B (OA-CA-090) makes it so,
  at any distance from the radar. Every other condition stays: the 3 NM area, FL 230, the feed state, freshness and the scan gap.
  The mode is set by the host (`SeparationSettings::basis`, `Basis::Track`, through `regional_set_separation`); the default is
  radar-based mode.
  - **Settings of a run.** The session takes the basis and both declarations of OA-CA-090 from a file named by
    `--separation-config FILE` on `run`: the first line `OA-SEPARATION` and `1` separated by a tab, then `basis=radar|track`,
    `adsb_areas_validated=yes|no` and `feed_labels_non_direct=yes|no`, each once; anything else is refused. They are written to
    the input log as record 54 before the first cutoff, so a replay takes them from the log, and a log without the record
    replays with the default. Under a preset with a minimum below 5 NM the default is written, and counts as given, when there
    is no file. While they are given, the status says the basis and the declarations that are on
    (`SEP RADAR` or `SEP TRACK`, `+ADSB AREAS`, `+FEED LABELS`): a status of the ISR kind with subject 1, drawn on the strip
    after the ISR count, and a line of `settings.tsv`. The 3 NM areas are the preset's volumes. Without the file, under a
    preset with no minimum below 5 NM, nothing changes.
  - **Source.** FAA JO 7110.65BB para 5-5-4d3(a)(3), ERAM: "When operating in track-based display mode", as the third of three
    alternatives to the radar range conditions, and (b) "The preferred sensor and/or ADS-B is providing reliable targets", which
    holds in every mode. JO 7210.3EE para 8-2-1c5: "When the facility is operating in track-based display mode." For STARS Fusion
    7110.65BB 5-5-4b gives "Fusion target symbol - 3 miles" and "When displaying ISR in the data block - 5 miles", with no range;
    what in STARS sets ISR is not in the pages (OA-DSP-140), and JO 7210.3EE 3-6-7 NOTE 2 says "Multi-sensor mode does not
    support 3 NM separation".
  - **Our own choice.** The documents say only that the mode replaces the range conditions; what "track-based" means for the
    engine is ours: no range limit, and the sources read together (a plot of the latest radar, a report of the latest direct
    ADS-B) with each source's own reliability test, not the latest plot alone. The record holds each radar's own plots of an address (up to 4 radars) and the latest
    ADS-B report of an address. Whether the facility is in track-based mode is a host
    fact the engine cannot read from its inputs.
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** A host that sets the mode when the facility is not in it gives 3 NM at any distance from the radar to
    tracks with a fresh plot.
  - **Tests.** `track_based_mode_drops_the_range_limit_and_keeps_every_other_condition` and
    `the_track_is_read_over_its_radar_and_its_adsb_together` and `a_settings_file_names_each_setting_once_and_the_status_says_them`
    in `separation_mode.rs`; `the_separation_settings_are_logged_said_and_replayed_from_the_log` in `tests/separation_session.rs`.

- **OA-CA-092** A radar whose plots for a track are missing or late stops making that track eligible, measured from the plots and
  not only from the radar's feed state. The mode keeps, for each address and each radar that has plotted it (up to 4 radars), how
  many scans of that radar followed its first plot or its last scan gap (`RadarRun::run`, at most 2). A run counts scans, not
  receipts: a plot adds one only when its own time is at least half a scan after the last one counted, so copies, split reports
  and a burst of one scan count once. A plot more than one scan and a half (3 halves of the radar's period) after that radar's
  previous plot of the track restarts the count at 0, and so does a plot that arrives when the latest had grown older than two
  scans: the run ended with it. A plot received more than one scan less one second (`LATE_MARGIN_NS`) after its own time ends the
  run too and counts for nothing, also as the first of a run: it starts and restarts none, and no earlier plot of that radar for
  the track counts after it; one received no later than that reaches a frame, at one a second, within a scan of its time, so a
  radar's steady delay gives one minimum and not one that comes and goes. A plot older than the latest is otherwise ignored. A radar's first plot of a track
  starts its count at 0: it never takes another radar's. A fifth radar takes a free place, else the place of the oldest radar
  that has no run and is late or has had a gap, so that radars taking turns cannot keep a track from ever having a run, and a
  radar with a run is kept over one without; otherwise its plot is not kept. A plot of a radar not in the site table is not kept.
  The records of an address are dropped when the tracker no longer holds a track of it, and begin again when its filter does
  (OA-CA-070, evidence), so a returning or different aircraft builds its own counts. The mode's clock moves back only when the
  tracker's clock steps, and then all evidence is dropped. A track new to the record, or after a gap, is ISR for the radar's
  first two scans even with every setting off (10 s on a 5 s radar, 24 s on a 12 s radar).
  Whatever period the site table states, a plot more than 24 s old (`MAX_PLOT_AGE_NS`) makes no track eligible, and a radar with a
  period of 1 s or less never does: a plot has to be received a second sooner than a scan after its time, and there is no such
  second.
  - **Source.** None for the numbers. JO 7110.65BB 5-5-4d3(b) says the preferred sensor "is providing reliable targets" and JO
    7210.3EE 8-2-1a asks that "radar reliability" be considered; neither says how it is measured.
  - **Our own choice.** The gap of 1.5 scans (`GAP_HALF_SCANS` = 3 halves), the 2 plots in a row (`RUN_NEEDED`), the 4 radars to an
    address (`RADARS_PER_ADDRESS`), and keeping a record as long as a plot of any radar is fresh are ours. That any radar that meets
    every condition makes the track eligible (the orders say "the preferred radar", which the session does not know) is ours: some
    single sensor meets every condition, and it also ends the flicker between a 60 NM MSSR and a 40 NM radar in overlapping
    coverage. Eligibility from a first plot was left out because the rule could then see no gap longer than the freshness limit, the
    record of the track having gone by then (not measured on a recording). A run started late holds the same records as one that saw
    every frame, and counts no higher than that one's. The 24 s are two scans of 12 s, the period of the slowest radar this
    repository names, the long-range ARSR-4 (`EN_ROUTE_RADAR_INTERVAL_MS`, OA-REG-073): **Estimate**, recalled and not checked
    against a published FAA figure; the next step is the one named there. It guards the table: 48 typed for 4.8 would make
    evidence of 96 s. A period typed too long but under 12 s is not seen, and gives less than 24 s.
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** A radar that delivers on time and is wrong is not seen by this rule. A radar whose plots are all received more
    than a scan less one second after their own time (3.7 s for a 4.7 s radar, 11 s for a 12 s one) never builds a count, which
    holds its tracks at 5 NM steadily; one whose delay varies about that limit ends the run at each late plot. A
    refilter of the same filter (a replay of held reports) is not a restart and keeps the counts. A track that has a gap every second
    scan never reaches the count on that radar. Two radars that each give a plot every second scan each have a gap, so neither makes the
    track eligible. A track that the tracker drops and takes back at once warms up again (10 s on a 5 s radar), which holds it at 5 NM
    for those scans.
  - **Tests.** In `separation_mode.rs`: `a_missed_scan_ends_a_tracks_eligibility_until_two_plots_follow_in_a_row` (1.5 scans exactly,
    one nanosecond over, the count after a gap, a record that has gone),
    `a_duplicate_plot_adds_nothing_and_a_late_one_is_ignored_and_a_radar_has_its_own_run`,
    `a_radar_steadily_late_gives_one_minimum_and_not_one_that_comes_and_goes`, `a_late_plot_is_not_the_first_of_a_run_and_restarts_none`,
    `the_late_plot_rule_makes_no_track_eligible_that_was_not_without_it`,
    `a_burst_of_one_scan_counts_once`, `a_plot_is_as_old_as_its_own_time_not_as_its_receipt`,
    `range_needs_both_the_plots_position_and_the_tracks`,
    `without_the_fusion_a_plot_is_applied_only_to_a_track_of_its_address_within_a_mile`,
    `a_clock_step_drops_all_evidence_and_a_radar_key_is_never_eligible`,
    `a_pair_straddling_the_edge_of_an_area_is_held_at_five_miles`, `with_no_three_mile_volume_nothing_is_marked`,
    in `surveillance/tests/separation_property.rs`
    `the_engine_never_gives_less_than_five_miles_where_the_reference_model_says_five` (1,200 random sessions, with and without the fusion,
    against a model that keeps every report in a list and asks for the minimum of each aircraft at its own place),
    `a_radars_first_plot_never_takes_another_radars_run`,
    `five_radars_taking_turns_do_not_keep_a_track_at_isr_for_good`,
    `a_radar_with_a_run_is_kept_over_one_without`,
    `an_mssr_and_a_non_mssr_radar_in_overlapping_coverage_stay_eligible_every_scan`,
    `the_plot_clock_never_moves_back`,
    `a_track_the_tracker_dropped_or_restarted_takes_its_radar_and_adsb_records_with_it`,
    `the_run_is_judged_by_each_radars_own_period`, `no_period_makes_a_plot_or_an_altitude_last_longer_than_24_s`,
    `a_site_with_a_period_of_one_second_or_less_never_makes_a_track_eligible`, and the earlier record tests of OA-CA-070. In the session
    (`surveillance/tests/separation_tests.rs`): `a_restarted_filter_takes_the_tracks_radar_run_with_it`,
    `a_dropped_track_that_returns_does_not_keep_its_radar_run`.

- **OA-CA-093** A target derived from WAM or multilateration is never a basis for 3 NM separation, and neither is an ADS-R or TIS-B
  rebroadcast or any report that is not the aircraft's own ADS-B transmission: only reports of the direct kind (OA-CA-090) reach
  the ADS-B record, and nothing else makes a track eligible but a radar plot. A track with only such reports is held at 5 NM.
  - **Source.** FAA JO 7210.3EE para 3-6-2c: "Targets derived from WAM may not be used to provide 3 mile separation in the En Route
    Automation System (EAS)", with its NOTE "3 NM targets are not derived from WAM within the EAS". JO 7110.65BB para 5-1-2c NOTE:
    "Targets derived from WAM cannot be used to provide 3 NM separation in the EAS." JO 7210.3EE 3-6-7 NOTE 2: "Multi-sensor
    mode does not support 3 NM separation"; JO 7110.65BB 5-5-4c: STARS multi-sensor mode, 5 miles, which "displays target symbols
    derived from radar, ADS-B, and WAM".
  - **Our own choice.** The repository's multilateration kind (`ReportKind::Mlat`, the readsb source type) is not WAM, and may be
    community multilateration; it is treated as WAM because it is the same kind of target and no source allows it. ADS-R and TIS-B
    are left out because no source states a condition for them. The orders name no WAM certification or integrity value for 3 NM;
    none is invented, and a WAM target in STARS Fusion is a case for the fused track and not for the source (a hole).
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** A track that only a WAM or rebroadcast source sees is held at 5 NM where the facility, in Fusion, would
    have shown 3 NM: more alerts, never fewer.
  - **Tests.** `rebroadcast_and_multilateration_reports_are_never_a_basis_for_three_miles` in `separation_mode.rs` (each of the four
    other kinds, and a multilateration report after direct ones) and the ADS-R and multilateration aircraft of
    `with_the_areas_validated_a_good_direct_adsb_track_is_eligible_and_the_others_carry_the_isr_mark` in the session.

- **OA-CA-071** Every key of the conflict-alert configuration has a row in `oa_ca::keys::CA_KEYS`, and
  `ca_check` takes the range of each key from its row (OA-SAF-025). The refusal for a key, its text and the order
  of the checks are those of OA-CA-013: a value one step outside either end of a row is refused by the key's name,
  the end itself is accepted or refused as the row says, and a value that is not finite is refused.

- **OA-CA-072** When the tracker gives an aircraft another key, conflict alert goes on under the new key. Its
  state is renamed by `ca_rename_key` (`crates/oa-ca/src/rename.rs`): each open alert that names the old key names the
  new one with its start, peak and counts as they were, and the pair is put in order again (`addr_a` below `addr_b`),
  which reverses it when the old key was the larger of the pair or the new key passes the partner. The memory of a
  lost altitude is the new key's too. Where the new key already had an alert with the same partner, one alert stands
  and takes the worst of both, field by field; the join is counted in `CaRenamed::merged`.
  - **Join.** The alert with the earlier start is the base (the pair, `start_ns`, `ttl_first_s`); with equal starts
    the alert of the smaller original key wins (the old key's alert if the old key is below the new one, else the
    alert the new key had). `end_ns` is the later of the two. `min_h_miss_m` and `min_v_miss_ft` are the smaller (a
    NaN, no altitude, yields to a number; both NaN stay NaN). The peak (`peak_ns`, `ttl_peak_s`, `h_now_peak_m`,
    `h_miss_peak_m`, `h_eff_m`, `v_eff_ft`, `alt_ft`, `lat_e7`, `lon_e7`) is that of the alert with the more urgent
    peak: the smaller `ttl_peak_s`, then the smaller `h_miss_peak_m`, then the earlier `peak_ns`, and the base if all
    are equal. `flags` and `ground_either` are the union. The three tick counts are cycles of the alert: two alerts
    whose spans share a cycle (the later start is not after the earlier end) counted that cycle twice, so the larger
    of each count stands; alerts whose spans are apart counted different cycles, so the counts are summed (saturating).
  - **Self pair.** An alert between the two keys is one aircraft and ends as a normal close: it is pushed into the
    alert log with `AF_SAME_AIRCRAFT` (512, "same aircraft after a radar-to-ADS-B match") added to its flags, counted
    in `self_pairs` and in the totals as closed (and as dropped, with `AlertLog::overflow`, if the log is full). Its
    onset-ledger entry closes at the same time with a record of the same reason.
  - **Controls.** The pair and group suppressions that name the old key follow it
    (`oa_safety::inhibit::controls_rename_key`) with their windows, ids and alert starts, in canonical order. A pair
    suppression on (old, partner) carried to (new, partner) is kept, because it is the same two aircraft; where its
    alert joined another, the suppressions that name the start of the alert that goes follow the alert that stands
    (`controls_move_alert_start`, called by the session before the rename, which finds the joins) and a suppression
    that names any other start of the pair does not move. A pair suppression between the two keys themselves is one
    aircraft's: if it is in force at the change it is ended there (its window cut at that time, as an explicit
    removal does, the record kept), counted in `pairs_removed`; one already ended is left. Each control touched is
    listed in a `ControlChanges` (id, kind, alert start before and after; at most `CONTROL_CHANGES_MAX`, 8, and the
    rest counted in `unlisted`). Nothing changes when the keys are equal or the new key is zero.
  - **Tests.** `crates/oa-ca/tests/rename.rs` and `crates/oa-safety/tests/rename.rs`; the session's use is
    OA-REG-100.

- **OA-CA-074** A conflict alert has a severity grade, and the alert lists have a written order (row w2-72). The grade
  is `oa_ca::grade::grade_at` of the alert: `Warning` for a loss of separation now or within 30 s, `Caution` within
  60 s, `Advisory` after that, from the most urgent time to loss the alert has predicted. That time only gets sooner,
  so a grade rises in the cycle that finds the loss sooner (an alert that opens at `Advisory` and finds the loss 5 s
  away on its next cycle is `Warning` on that cycle) and never falls while the alert is open. A time that is not a
  number grades `Warning` and is listed first in its grade: an alert whose urgency is unknown is shown as the most
  urgent. The lists are ordered by `list_order_cmp`: the higher grade first, then the sooner time to loss, then the
  alert open the longer; `list_order` ends with the lower pair of addresses so that equal alerts keep one order.
  - **Source.** NTSB AIR-26-02 recommends (A-26-20) that the FAA make the conflict alert "more salient and meaningful ...
    based on the severity of the conflict triggering the alert", and records that the alert the DCA controllers heard
    was the same whichever of the three algorithms raised it (section 1.7.8.4). FAA TC-17/61 records supervisory
    controllers asking for a more salient conflict alert and a change of colour inside 3 miles. Neither gives a
    grade or a threshold: the three grades and the two times (`WARNING_TTL_S`, `CAUTION_TTL_S`) are Avila Labs' own, labelled ours, for a facility to adapt. The 20 s a controller needs to call
    and an aircraft to start to move (the FAA's nuisance criterion, HFES 2008) is the basis of the 30 s.
  - **Order of each list.** Conflict alert list, banner and the frame's rank (`list_order_cmp`, then the pair that cannot be
    drawn, then the session's order): grade, sooner time to loss, longer open; a pair held under suppression keeps its
    place. Terrain list (OA-DSP-095) and the frame's terrain rank: warnings
    and protection losses before cautions, then the sooner time to impact (`ttv_min_s`, the shortest time to violation over the
    alert, zero when it is below the floor now), then the longer open (`start_ns`), then the lower address last; Avila Labs' own,
    unsourced, and the same keys as the conflict list (a margin in feet is no time and is no key). Where a marker stands (on the
    map, off it, no position) is no key: it says where the alert shows, not how severe it is, so an alert with no marker takes the
    place its severity gives it, its row still tagged `OFF MAP` or `NO POSITION`, and when the list is full the rows left off
    are the least severe whichever of them have a marker (the heading counts them, `LA n (+k NOT LISTED)`). It was the first
    key until 16 December 2026 (row w2-72); the order of the engine is the order of the list, and the display's own sort
    is by severity alone, stable. The other nets rank within themselves without a list: the final monitor by time to the
    entry, the conflict probe by time left (none last), the others by address (OA-DIF-004). A grade never changes the
    moment an alert fires: an alert opens at the grade of its first cycle and is raised only by a later cycle that
    finds the loss sooner (`an_alert_fires_at_the_grade_of_its_first_cycle_and_keeps_it_on_the_next`, `crates/oa-ca/tests/ca.rs`; the rise and the never falling are `grade.rs`).
  - **Sound grades.** The sound (row w2-69, OA-CA-083) takes the grades 1 to 3 of `oa_ca::grade::Grade` for the
    conflict alert and the alert's own grade for terrain (2 caution, 3 warning), so the visual and sound grades are one
    answer by construction: an event states the grade of its alert record (`aural_stated` of the kit checks it).
  - **Approach runway verification (JO 7110.65 5-14-9).** Not built; held pending Connor's decision (held 9 Dec as a terminal
    function). It would need the runway and approach clearance state of the flight, the final approach course of
    each runway, and an alert list of its own with its own order.
  - **Measured load and nuisance.** 16 December 2026, `regional-nuisance` on the nationwide clip of 19 November 2026 (20:50
    to 22:00 UTC, 16,174 aircraft; this row changes no conflict alert or terrain warning, so one run serves main and
    this change). Alerts raised 149,359. Open per frame: mean 2,201.7, most 2,465 (4,198 of 4,201 frames with 32 or more); the
    list holds 8 rows: 8 alerts held a row when they opened, 112 waited for one, 149,239 never held one, and the worst wait
    for a row is at least 1,949 s (still waiting at the end of the clip). The FAA's seven categories, each alert in the first
    that fits: tracking error 69,641 (46.6 %), repeat 360, obnoxious (under 20 s) 2,052, no action needed 4,590, already
    addressing, someone else's problem and other separation type 0 each (they need a controller), needed (loss or near)
    47,882 (32.1 %), unverifiable 24,834 (16.6 %). The ZJX hour of 12 December 2026 (15:30 to 16:30 UTC) has 9,068 alerts: open
    per second mean 92.1, most 279; from the alert file, with the grade of each alert at its end and the list rows by the
    written order each second, the worst wait for a row is 322 s and 8,610 alerts never held a row. The nationwide hour is a
    flood of tracking-error alerts, not a count of what a controller would see; the clip's per-frame list is the measurement
    this row's list order is judged on.
  - **Tests of order.** `the_ca_list_is_in_the_written_order_and_counts_the_alerts_that_do_not_fit` and
    `the_terrain_list_is_in_the_written_order_and_counts_the_alerts_that_do_not_fit`
    (`crates/oa-reference-display/tests/alert_lists.rs`);
    `the_frames_conflict_pairs_are_in_the_written_order_past_the_rows_of_the_list` and
    `the_terrain_order_is_severity_then_time_to_impact_then_time_open_then_address` (`surveillance.rs`).
  - **Tests.** `crates/oa-ca/tests/grade.rs`.
- **OA-CA-075** `oa_ca::grade::pair_diverging` says whether two tracks are diverging: the horizontal distance is
  growing now and the vertical separation is not shrinking, each on the straight lines the alert predicts. It is the
  test the sound of OA-CA-083 uses and the measurement classifier of `tools/oa-regional-measure` (`scale_alert_load`).
  The shortest way over the antimeridian is taken. It first had no vertical and counted a pair on one velocity as
  diverging; OA-CA-083 replaces that. Tests: `crates/oa-ca/tests/grade.rs`.

- **OA-CA-083** Each sound of a conflict alert is due, continues and stops by a written rule, and the engine states it
  (row w2-69, `docs/design/AURAL_ALERTS.md`); the display only plays. Each frame, from the alert state the session
  already has, the session states one aural event for each conflict alert, terrain alert and Mode C intruder alert that
  sounds, and one for each sound that stops (OA-DIF-032). An alert sounds while it is listed unacknowledged
  (`ack` 0) and, for a pair, the pair is not diverging; its grade is the alert's own (OA-CA-074), so a rise of grade
  is a raised sound and a fall never happens while the alert is open.
  - **Start and stop.** The first frame the alert sounds is a start, with the frame's time; the frames after it
    continue, with that start. The sound stops once, in the first frame it is not due: acknowledged when the alert is
    listed with `ack` other than 0, diverging when the pair is diverging, alert closed when the alert is not listed.
    An alert that comes back (an expired suppression) sounds again from that frame, with the same alert start and a
    new sound start. Identity is the alert's: the net, the three keys and its start.
  - **Diverging.** A pair is diverging when it is opening horizontally now (a relative speed of at least
    `STATIONARY_SPEED_MPS`, the closest approach behind it, and a range rate above 0) and its vertical separation is not
    closing. The vertical closes when the higher aircraft descends toward the lower, or the lower climbs toward the
    higher, faster than a level rate (`LEVEL_RATE_FPS`); it is left out when an altitude is not known on either
    track (the alert judges the pair horizontally, as the conflict alert does), and a vertical rate not stated for a
    track with a known altitude cannot rule a closing out, so that pair is not diverging. A pair on one velocity keeps
    its distance and is not diverging. A velocity not stated on either track says nothing of the motion: not
    diverging. The positions, altitudes and rates are the frame's; the velocities are the engine's own forecast of the frame's
    time, which the alerts read and which for a coasting track is not the velocity the frame states (OA-TRK-493). A turn
    that brings the pair together ends the diverging in the frame whose rows show it. No sound is made for a pair that is diverging, and one that was sounding stops, diverging, in the first
    frame it is; the alert, its grade and the lists are not changed by it. The one exception is a sound said again
    after a take-over or a restart (OA-REG-139, No sound lost).
  - **Why.** The sound is withheld for the pair the controller need not act on, as the nuisance criterion of FAA
    TC-07/22 and HFES 2008 and NTSB AIR-26-02 (section 1.7.8.4, alerts for diverging aircraft) say; it stays until the
    controller acts, as BFU 10/2004 recommends (`docs/M5_DESIGN.md`). Neither says how a diverging pair is told; the
    rule is Avila Labs' own and is labelled ours, for a facility to adapt.
  - **Acknowledgement.** The existing entries: the suppression of a pair (`CA_SUPPRESS`, kind 40, for a conflict alert
    or a Mode C intruder alert, OA-CA-085) and the area and group inhibits, each audited as `AlertAcknowledge` and
    replayed with the other entries; JO 7110.65BB 5-13-1c.2 and 5-14-6c.3 treat the suppression as the
    acknowledgment. No new entry is added.
  - **Tests.** `crates/oa-ca/tests/grade.rs`; `aural_events::tests` and `alert_control_tests.rs` in
    `tools/oa-regional-session`.
- **OA-CA-084** The written list of the alerts that sound is `docs/design/AURAL_ALERTS.md` (row w2-69). It names each
  alert the engine raises that ERAM or STARS sound (conflict alert, terrain, Mode C intruder), with the public source
  of the alert and, where the sound is not public (it is not, for ERAM and STARS), says so with why and the next step,
  inventing no source. It lists the alerts the engine raises that have no sound, the words ERAM and STARS show for the
  emergency codes, the grade each event states, when it starts and stops, the diverging rule and the
  entries that acknowledge. A test holds the table to the kit's and the session's tables of kinds.
  - **Tests.** `the_written_list_names_what_the_engine_and_the_kit_sound`
    (`tools/oa-display-kit-reference/tests/reference.rs`).
- **OA-CA-085** A controller can suppress a Mode C intruder alert, and the suppression acknowledges it (row w2-69).
  JO 7110.65BB 5-14-6c (STARS) and 5-13-1c (ERAM): the suppress function may be used to suppress the display of a
  specific CA/MCI alert (5-14-6c.1), the computer entry of a message suppressing it constitutes acknowledgment
  (5-14-6c.3; 5-13-1c.2), and it may not be suppressed at or for another control position without coordination
  (5-14-6c.4; 5-13-1c.3). The console's `CA_SUPPRESS` (the selected flight and the other aircraft's address, entry
  kind 40) names an intruder alert as it names a conflict alert, through the same request path, audited as
  `AlertAcknowledge` and replayed. The pair is an intruder alert when it is open and no conflict alert is shown for
  it. The suppression covers that alert instance (the pair and the time the alert was first seen), is in force for
  the command's window, and ends when the pair parts (the alert closes) or a track is lost, with the reason on the
  audit chain, as for a conflict alert. Within the window the alert is listed as suppressed and its sound stops,
  reason acknowledged (OA-CA-083, OA-DIF-034).
  - **Ownership.** Read as: the position that enters it owns the flight of at least one of the two aircraft (the
    owner stated, not in doubt, the entering position's unit, and one flight only at the address); otherwise the
    entry is refused without a command being made, with the reason. The conflict alert's entry has no ownership check
    today and is unchanged. The aircraft with no flight is not selected, so it is not held to the identity check the
    conflict alert's second aircraft is.
  - **Tests.** `an_intruder_suppression_acknowledges_the_alert_and_stops_its_sound`,
    `an_intruder_suppression_ends_when_the_pair_parts` and
    `the_position_that_owns_either_flight_may_suppress_and_no_other` (`alert_control_tests.rs`);
    `a_console_suppression_of_an_intruder_alert_is_held_to_the_owning_position` (`operator.rs`);
    `an_intruder_sound_stops_once_in_the_frame_the_controller_suppresses_it` (`crates/oa-display-kit/tests/kit.rs`).
- **OA-CA-086** An emergency code is flagged, published and sounded (row w2-69, `docs/design/AURAL_ALERTS.md`). For each
  confirmed track whose emergency state is not none (OA-TRK-460) the session lists one alert on net 10, identified by the
  aircraft (`key_a`) and the emergency's Mode 3/A code (`key_b`: 7700, 7600, 7500 or 7400), with no grade, unacknowledged,
  required, marking the aircraft, the sources that state it in `state` (bit 0 the code, bit 1 the ADS-B status) and the
  engine's own text, `<aircraft> EMERGENCY 7700`, `RADIO FAILURE 7600`, `HIJACK 7500` or `UAS LOST LINK 7400` (`... ADS-B`
  when only the status states it), numbered messages 649 to 655. The words ERAM (`EMRG`, `RDOF`, `HIJK`, `LLNK`) and STARS
  (`EM`, `RF`, `HJ`, `LL`) show in the data block are in the written list; the alert is not a copy of either screen. A
  change of code is a new alert with its own start. Its sound is kind 4: it starts in the first frame the alert is
  listed, continues, and stops once, alert closed, when the code leaves the emergency value or the track is lost; no
  alert of the net is ever diverging (it has no pair). The grade is none because no public source grades the codes.
  - **Acknowledgment (ours, not FAA behaviour).** JO 7110.65BB gives no sound for these codes and no acknowledgment. The
    sound stops when the code leaves the value (reason alert closed) or when a controller acknowledges the alert of the
    aircraft: `AlertControlRequest::EmergencyAcknowledge { addr, code }`, through the audited alert-control path (the
    principal checked, the audit record appended before it takes effect, a refusal audited, logged and replayed, an
    additive request tag). It is refused unless that alert is listed and once for an aircraft; it silences the sound
    only: the alert stays listed with its words, `ack` acknowledged and the same start, and the sound stops once,
    reason acknowledged. It has no end time and ends with its alert, the end on the audit chain under its principal, so
    the aircraft under a new code (a new `key_b`) sounds again. A display enters it with entry kind 56 (the aircraft and the code), typed `EMERGENCY_ACK <principal> <role> <aircraft> <code> <reason>`, read into the same request, and the removal kind is `emergency`.
  - **Tests.** `an_emergency_alert_is_one_aircrafts_with_its_codes_words_and_a_start_that_holds`
    (`presentation_tests.rs`); `an_emergency_code_sounds_until_the_code_leaves_the_value_and_is_never_diverging` and
    `an_emergency_alert_listed_acknowledged_is_silent_and_stops_acknowledged` (`aural_events_tests.rs`);
    `every_stated_emergency_has_words_that_name_its_source` (`emergency_alerts.rs`); the kit's
    `an_emergency_code_sounds_for_each_code_and_stops_once_when_the_code_goes` and
    `a_code_changed_in_flight_stops_the_old_sound_and_starts_the_new_one`, and the recorded scenarios
    `aural_emergency_codes`, `aural_emergency_adsb` and `aural_emergency_acknowledged`
    (`tools/oa-display-kit-reference/tests/reference.rs`);
    `an_acknowledgment_of_an_emergency_alert_silences_its_sound_only_and_ends_with_the_alert`
    (`runtime/transaction_tests/alert_control_tests.rs`); the table's own tests in
    `crates/oa-safety/tests/emergency_ack.rs`; `the_alert_of_a_code_and_a_status_names_what_stands_and_who_states_it`
    (`emergency_alerts.rs`).

- **OA-CA-094** A controller's mark is a third source of the emergency (row w4-02). A pilot may declare an emergency
  by voice and squawk nothing (JO 7110.65BB 10-1-1 c; 10-2-5 a: the pilot, facility personnel or the operator declare
  it). A marked aircraft has one alert on net 10 with bit 2 of `state`, whose words are `<aircraft> EMERGENCY STATED
  <position>` when neither the code nor the ADS-B status states what stands. The mark ranks as a general emergency
  (7700); the highest of the three stands and no source lowers another (`oa_track_core::emergency::with_stated`).
  There is no hijack mark. A controller told of a hijack by voice has the pilot set code 7500 (10-2-6 a, which is
  about assigning that code after a spoken report): the alert and its sound then come from the code, and until it is
  squawked nothing here states a hijack; a mark made then states a general emergency only. A session in which
  nothing is marked writes the alert and log bytes it did before.
  - **Tests.** `a_stated_emergency_ranks_as_general_and_lowers_nothing` (`oa-track-core`);
    `every_order_of_events_up_to_five_agrees_with_the_model` (`emergency_marks_tests.rs`);
    `a_mark_is_a_quiet_general_emergency_and_only_a_higher_one_sounds` (`alert_control_tests.rs`);
    `the_emergency_section_is_there_only_with_an_emergency_and_round_trips` (`crates/oa-display-interface/tests/codec.rs`).
- **OA-CA-095** A mark is entered in one action on the selected aircraft or on a track's key, with no detail and no
  flight plan needed: every aircraft the scope shows can be selected, with a flight or none. A selection made by
  another position is not marked without its key and is refused by name. A flight that is on no track, or cannot be
  seen at all, is marked by its callsign (`EMERGENCY_FLIGHT <callsign>`, its own word, never the key's). With no flight
  of that name the pilot is marked all the same, under the name typed, listed NO FLIGHT PLAN, NO TRACK, and only a
  controller puts it on a track. No emergency is refused for its name: with two flights of it and no plan number, or a
  number that fits none, the mark is tied to neither and says `<n> FLIGHT PLANS: WHICH?`, and
  `EMERGENCY_FLIGHT <callsign> <plan number>` then ties that mark without making a second. The name again, with
  nothing that says which flight it is, may be another pilot's: the answer gives the mark that has the name and how
  to mark the other, by selecting it, or by giving the first its plan number and entering the name again. While the picture is withheld, a track the tracker holds is
  marked by its key or by selecting it; a key it holds no track of is refused as that, or, with the tracker failed,
  with `use EMERGENCY_FLIGHT <callsign>`. A
  key that also reads as the callsign of another aircraft (`EMERGENCY ACA123`) says neither and is refused. A mark is
  entered by any position the alert-control path lets acknowledge: the principal is checked, the entry and its refusal
  are audited, and the command is logged and replayed. Where the entry records are deferred (OA-REG-116) an entry that
  adds a warning or keeps one takes effect at once and never waits for the disk: a mark, a plan given to one, a detail,
  `EMERGENCY_CHECKED`, and a move of a mark that is on no track. One that takes something away waits for its record: the
  end, a detail set back, a move off the aircraft the mark is on, and a pass said to be made. A record lost of one that
  took effect is counted and told as OA-REG-116 says. An end or a move that waits is refused when any position then
  marks that aircraft or states a detail of it (a detail refuses the end, and the same detail's setting back), and no
  other control's entry touches it. Each reply names the aircraft, accepted or refused, at once or after the wait
  (`EMERGENCY E3 UAL101`, or its key), and a plan given to a mark says `PLAN ADDED, NO NEW MARK`. The record says the
  aircraft whose mark ended, the flight passed and to whom, the plan entered and the flight it tied, and every number
  of an `EMERGENCY_CHECKED`, up to 32. `UNDO` takes back no mark. At most 32 are held (our own bound); a mark
  past it is refused and none is dropped. A controller marks an aircraft or a flight once: a second mark is refused
  with the number of the first. A mark ends by `EMERGENCY_END` with a reason; one that is not on the selected
  aircraft also needs the aircraft's callsign or key, and another name is refused.
  - **Tests.** `a_mark_needs_nothing_but_the_aircraft_and_one_aircraft_has_one`,
    `a_full_table_refuses_the_next_mark_and_drops_none`, `an_end_names_the_aircraft_unless_it_is_selected`,
    `a_pilot_on_no_track_is_marked_by_his_name_with_a_flight_plan_or_none`,
    `two_flights_of_one_name_are_told_apart_by_their_plan_numbers`,
    `a_second_pilot_of_one_name_is_told_how_he_is_marked`,
    `a_key_the_tracker_does_not_hold_is_refused_with_what_is_true` (`emergency_marks_tests.rs`);
    `a_held_track_is_marked_and_lost_while_the_picture_is_withheld` (`emergency_session_tests.rs`);
    `any_aircraft_is_selected_and_marked_at_the_console`,
    `a_mark_by_a_word_that_is_another_aircrafts_callsign_is_refused`,
    `a_held_track_is_selected_and_marked_while_the_picture_is_withheld` (`operator_entry_tests.rs`);
    `a_flight_on_no_track_is_marked_while_surveillance_is_withheld` (`emergency_session_tests.rs`);
    `a_mark_that_is_refused_or_not_audited_does_not_take_effect` (`alert_control_tests.rs`);
    `the_entries_read_a_mark_with_nothing_else_and_each_detail_with_its_number` (`emergency_console.rs`);
    `a_mark_and_its_details_reach_the_relief_and_the_handoff_and_replay_exactly` (`entry_live_tests.rs`);
    `a_plan_of_a_flight_on_another_track_marks_the_second_pilot` (`emergency_marks_tests.rs`);
    `an_entry_before_the_first_frame_after_a_restore_is_as_any_other` (`emergency_session_tests.rs`);
    `what_adds_to_a_mark_takes_effect_at_once_and_what_takes_away_waits`,
    `no_other_control_throws_out_an_entry_on_a_mark_that_waits`,
    `a_mark_that_is_refused_since_one_is_held_keeps_that_one_from_ending`,
    `a_detail_said_again_is_not_cleared_by_an_entry_made_before_it`,
    `a_mark_whose_record_is_lost_stands_and_is_told_and_counted`,
    `the_record_says_the_flight_passed_the_plan_tied_and_the_aircraft_ended`,
    `a_refused_move_cancels_another_positions_end_only_of_the_mark_that_is_held`,
    `an_entry_that_waits_is_refused_with_the_callsign_its_aircraft_has_now`,
    `the_refusal_record_of_an_entry_that_waited_names_the_aircraft`,
    `a_restored_session_keeps_a_mark_whose_record_was_queued_or_lost`,
    `thirty_two_emergencies_of_three_digits_are_checked_by_one_entry` (`emergency_deferred_tests.rs`);
    `a_restart_keeps_a_mark_whose_record_was_still_queued_and_says_when_it_is_lost` (`entry_live_tests.rs`);
    `the_reply_to_an_entry_on_a_mark_names_its_aircraft_with_deferral_on_and_off`,
    `an_end_refused_while_it_waits_names_the_aircraft` (`operator_loop_tests.rs`).
- **OA-CA-096** A mark makes no sound: it is listed acknowledged, and an emergency of 7700 already sounding stops,
  reason acknowledged. A code or status that raises a higher emergency is a new alert, which sounds. A mark quiets a
  general emergency only: a radio failure (7600) or lost link (7400), from before the mark or after it, keeps its
  own alert, sound and words beside the mark's, and the word at the symbol says both (`EM RF`, `EM LL`), since the
  controller has to know that the pilot may not hear. Ending a mark leaves what the code and status state, which
  sounds unless acknowledged by command.
  - **Tests.** `a_mark_is_a_quiet_general_emergency_and_only_a_higher_one_sounds` and
    `a_mark_quiets_the_same_emergency_and_its_end_leaves_the_squawked_one` (`alert_control_tests.rs`);
    `a_radio_failure_keeps_its_own_alert_and_sound_beside_a_mark` and
    `a_squawk_acknowledged_by_command_stays_quiet_when_the_mark_ends` (`emergency_session_tests.rs`);
    `an_emergency_word_is_not_lost_among_sixty_aircraft` (`tools/oa-display-kit-reference/tests/emergency_list.rs`).

- **OA-CA-097** The mark is on the aircraft, and one rule holds in every picture: a mark is on a track only while the
  tracker holds that track. While it does, nothing moves the mark but a controller's entry
  (`EMERGENCY_MOVE <number>` to the selected aircraft, audited as the others): not a join, a drop, a tag, a swap, a
  refiled or closed flight, a stale feed or a key used by radar alone; the fusion's own renaming of a track is the
  same aircraft. It stays until a controller ends it.
  - The tracks are the tracker's, not the rows a frame shows, so a track feed that is slow or lost, flight data only,
    the raw picture and recovery from it are read alike: a held track gives the mark its place, and an entry can name
    it. A frame that ties no flight to any track changes no label by that, and the list says when the picture is
    withheld.
  - When the track dies, for whatever reason, the mark comes off it and every position is told by a required status
    (kind 28), `E3 OFF TRACK <time>: FIND AIRCRAFT`, until it is acknowledged (`EMERGENCY_CHECKED`) or the mark is on
    a track again. Several that are off and unacknowledged are told in one line with their count and numbers
    (`3 OFF TRACK E1 E2 E3: FIND AIRCRAFT`; past what the line holds, the rest are counted `IN LIST`), those that wait
    for a report last and said to (`3 OFF TRACK E1, WAIT FOR REPORT E2 E3: FIND AIRCRAFT`).
  - An acknowledgement clears only what could have been read: `EMERGENCY_CHECKED <n> [<n> ...]` clears the marks named
    and no other, and none where a line of one came up less than 2 s before (our own time),
    `E3 CHANGED JUST NOW: READ IT AGAIN`. A mark that comes off with a change of label still up says both,
    `E3 OFF TRACK <time>, NOW X WAS Y`, and one entry clears both.
  - The last position is the last reported one: the tracker's at the time of the newest report, never carried
    forward.
  - While the picture is withheld, the flight of a track is the one the controller tagged it to, else the only live
    flight of its address whose callsign the track does not contradict.
  - The flight the session ties to the aircraft gives its label only. When the label of a marked aircraft changes or
    is dropped, the mark stays and every position is told by the same status until the change is acknowledged:
    `E3 NOW <new>, WAS <old>: CHECK AIRCRAFT`, or `E3 NOW <name> AGAIN: CHECK AIRCRAFT` where a flight of the same
    callsign is tied again; the pilot's emergency may belong to either, and the engine does not
    guess. A late or missing flight message drops no label.
  - A mark with no track is listed NO TRACK with its last position, altitude, time, label, address and flight. It
    goes on a track by itself only when all of these hold: it was last seen under 5 minutes ago; exactly one held
    track has its key, its address or its flight; the match is an ICAO address (not a radar handle, not an anonymous
    address, the key alone never) or the flight tied to it; the track says who it is, as below, and no flight tied to
    it has another callsign; it is within reach of the last position (the time since, at the fastest speed the
    tracker allows, with the errors of both); and no other mark is on it or also fits it. It raises the CHECK status
    until acknowledged: `E3 <name> FOUND AGAIN: CHECK AIRCRAFT`, or `ON TRACK` for the first track of a mark that
    never had one, which a flight's mark takes by the same rules without the age and reach tests, since it has no
    position. Otherwise the list proposes the one track it may be (`MAY BE <track>`), or counts them
    (`<n> POSSIBLE`), worked out anew at each frame, and only the controller moves it.
  - Silence is not agreeing. An address or a flight's data can be on another aircraft, so what a track says tells.
    The callsign a track says is the one it holds: the last its reports named, which a report without a callsign
    leaves standing (OA-REG-085), so an aircraft that has stopped naming itself says it until the track is dropped.
    Where the aircraft of the mark had said a callsign, the mark goes by itself only on a track that says the same
    one. Where it never said any, the callsign of its flight identifies it, once a track says that. With no flight
    nothing identifies it: the mark never goes on a track by itself, whatever the track says, and the list proposes the
    track by its address. A mark of a flight that never had a track is where a controller tags the flight, also when
    the aircraft there says nothing; a tie the flight data alone makes does not do. A track that has said no callsign
    yet does not take the mark, which waits for its report; one that says another never takes it. The list says
    `MAY BE <track>` the while, and a controller moves the mark at once.
  - While the tracker's clock gate holds a report of that track, or the track's newest report is one the gate held, what the aircraft calls itself is
    not known: the mark does not go on it by itself, stays as it was and is judged again at each frame, and the list
    says `WAITS FOR REPORT`, as the OFF TRACK status and the list's short form do. With radar a report the fusion was
    given and did not take is unread in the same way, and in every session so is one that says another callsign than the
    report before it, until the next says which it is. The next report that is read ends the wait, and so does the end
    of the track. The wait, for this or for a track that has said nothing, is said for 5 minutes at the most: after that
    the list says only which track it may be, the mark still goes on no track that has not said its callsign, and a
    controller moves it. A controller's entry does not wait.
    With the radar fusion what an aircraft calls itself is read as without it (OA-REG-098). With no track the mark keeps
    what is needed when radar contact and radio are both lost (10-2-5 b).
  - A controller marks one aircraft once. Where two marks come to point to one aircraft, a flight marked first and
    then its track, or two tracks the fusion's renaming brings together, both stay and each says `SAME AS E<n>` until
    one is ended or moved; two marks of one name and nothing else in common say `SAME NAME AS E<n>`; the engine merges
    nothing.
  - **What the engine cannot see.** Where two aircraft use one address while a track of it lives, the track is one to
    the engine, and a mark on it can be on the other aircraft with no status. Where another aircraft within reach has
    the address or the flight of a lost one and says its callsign too, the mark goes on it, and CHECK is up. The
    adversary counts these two apart; a mark on any other wrong aircraft it counts as a fault, with CHECK or without.
  - **Tests.** `an_adversary_that_knows_the_aircraft_finds_no_mark_astray` (7,500 seeded sequences through the
    session with moving aircraft, gaps in the reports and restarts from the log, the truth about each aircraft kept by
    the test, and 1,000 more, half with radar, where an aircraft that is gone has its address taken by another), `a_pause_of_the_track_feed_takes_no_mark_off_its_aircraft`,
    `a_mark_is_found_again_only_by_what_identifies_its_aircraft`,
    `a_mark_waits_while_the_aircraft_on_its_address_says_nothing`,
    `a_mark_does_not_go_on_a_track_whose_report_the_clock_gate_held`,
    `the_sequences_the_adversary_once_set_aside_have_no_fault`,
    `the_last_position_of_a_lost_mark_is_the_one_at_its_time` (`emergency_adversary_tests.rs`);
    `an_acknowledgement_clears_only_what_could_have_been_read`,
    `a_changed_or_dropped_label_is_told_and_the_mark_stays_on_the_aircraft`,
    `a_mark_with_no_track_goes_back_only_to_the_one_track_that_fits`, `one_track_is_found_by_no_two_marks`,
    `a_silent_track_does_not_take_a_mark_whose_aircraft_had_said_its_callsign`,
    `an_aircraft_that_never_said_a_callsign_is_found_by_its_flights_or_not_at_all`,
    `the_line_of_the_marks_off_says_which_of_them_wait`,
    `a_mark_waits_for_the_next_report_of_a_track_whose_last_was_not_read`,
    `a_held_track_with_no_flight_gives_the_mark_its_place_and_keeps_its_label`,
    `a_mark_comes_off_a_track_the_tracker_lets_go_and_that_is_told`,
    `one_aircraft_marked_as_a_flight_and_as_a_track_says_so_on_both`,
    `a_mark_goes_back_by_itself_only_in_time_and_by_an_icao_address_or_its_flight`,
    `two_marks_on_one_track_after_a_rename_both_stay_and_both_are_told`,
    `a_label_that_changes_back_is_told_against_the_one_in_between`,
    `a_controllers_move_and_the_fusions_rename_are_all_that_change_a_live_marks_track` (`emergency_marks_tests.rs`);
    `a_mark_whose_track_is_lost_stays_listed_until_a_controller_ends_it` (`alert_control_tests.rs`);
    `a_suspended_track_keeps_its_mark`, `a_coasting_track_keeps_its_mark_and_a_dropped_one_leaves_it_listed`,
    `a_closed_flight_leaves_the_mark_on_its_aircraft_and_is_told`,
    `a_swap_of_callsigns_leaves_the_mark_on_its_aircraft_and_is_told`,
    `a_flight_that_moves_to_another_aircraft_leaves_the_mark`,
    `a_track_taken_by_another_flight_keeps_the_mark_and_is_told`,
    `an_address_used_again_after_the_track_is_lost_does_not_take_the_mark`,
    `a_tagged_dropped_and_retagged_track_keeps_its_mark_and_the_frame_says_so` (`emergency_session_tests.rs`);
    `a_mark_does_not_go_on_a_track_in_the_frame_its_callsign_changes` (`emergency_adversary_tests.rs`);
    `a_mark_is_said_to_wait_no_longer_than_five_minutes`,
    `a_mark_moved_to_a_radar_track_stays_there_when_its_address_returns`,
    `a_mark_last_seen_after_now_is_not_put_on_a_track_by_itself` (`emergency_marks_tests.rs`);
    `a_change_is_acknowledged_after_the_clock_of_the_reports_steps_back` (`emergency_session_tests.rs`).
- **OA-CA-098** The details 10-2-1 asks for are stated one at a time in any order: the nature and the pilot's desires
  (1 to 32 of capital letters, digits, space and `. , - /`, refused by name otherwise), the aircraft type (2 to 4
  capital letters and digits; without one the flight's type is shown), fuel remaining in minutes (0 to 1440, shown
  as stated with its time, not counted down) and persons on board (0 to 999). Each holds its value, when and by
  whom; a new value replaces the old, `EMERGENCY_CLEAR` sets one back to NOT OBTAINED, and the log keeps each entry.
  `EMERGENCY_LIST` shows every mark held, a page at a time. The reference display lists them in a column of at most
  ten rows at the right of the status strip, above the radar picture and on no row of text: a mark found on a track
  again first, then the selected aircraft's with its type and its details, then those that want a controller's eye
  (no track, a changed label, not yet passed by voice), a line broken only between words, and what has no row counted
  (`+N MORE`, with the numbers of the selected ones among them). Where several marks are selected, each keeps its
  short form as far as the rows go. The selected aircraft's mark is never left out: where its row does not fit, its short form of at most
  two rows (number, callsign or key, fuel, persons, NO TRACK or CHECK) stands for it and what follows is counted.
  The column keeps at least four rows where the strip leaves them; otherwise the short form stands as one line
  wherever it fits. A mark is reported presented only when its own number and name are drawn. A radio failure or lost
  link last heard from a mark that is now on no track stays listed with it.
  - **Tests.** `details_are_stated_one_at_a_time_replaced_and_set_back`,
    `the_list_of_every_mark_pages_within_a_console_row`,
    `the_line_of_the_marks_off_names_every_number_it_holds` (`emergency_marks_tests.rs`);
    `the_type_is_the_flights_until_a_controller_states_one` (`emergency_session_tests.rs`);
    `the_entries_read_a_mark_with_nothing_else_and_each_detail_with_its_number` (`emergency_console.rs`);
    `every_entry_of_the_grammar_reads_into_a_request_and_back_to_the_same_action` (`entry_request_tests.rs`);
    `every_alert_control_request_has_its_exact_bytes` (`input_log_ext_tests.rs`);
    `the_list_stays_in_its_rows_with_the_selected_mark_and_counts_the_rest`,
    `long_details_are_broken_between_words_and_never_cut`, `a_status_row_that_reaches_the_column_is_not_covered`,
    `the_list_keeps_four_rows_with_every_banner_up`, `the_column_goes_on_below_a_row_that_reaches_into_it`,
    `with_no_column_the_selected_aircraft_still_has_a_line`,
    `the_selected_mark_is_never_left_out_and_what_is_listed_is_what_is_drawn`,
    `the_selected_mark_stands_at_every_text_size`,
    `every_selected_mark_keeps_its_short_form_as_far_as_the_rows_go`,
    `a_typed_name_a_first_track_and_one_aircraft_twice_are_said_as_they_are` (`emergency_list.rs` of the reference display);
    `an_emergency_word_is_not_lost_among_sixty_aircraft`, `the_list_is_clear_of_the_notices_at_any_height_of_the_strip`,
    `a_status_of_any_kind_is_reported_as_it_is_drawn` (`tools/oa-display-kit-reference/tests/emergency_list.rs`);
    `a_radio_failure_stays_on_a_mark_with_no_track` (`emergency_session_tests.rs`);
    `the_emergency_section_is_there_only_with_an_emergency_and_round_trips` (its limits).
- **OA-CA-099** A marked flight offered to or owned by a unit outside the facility is told to the sender by name in
  a required status (kind 27), since the link does not carry the mark yet: `NOT SENT TO <unit> ... PASS IT BY VOICE`.
  It is told however that came to be: an offer, a take, a mark made after it, a move onto such a flight's aircraft or
  a tie made after. A pass due is a record of its own for the mark and the flight, said by that flight's callsign in the status, the
  list, the frame and the briefing: a retag, a move or a second flight of the mark leaves it standing, and the second
  gets its own. At most 32 are held (our own bound); one past them is still told, and says the list is full. It stays
  until the sending position enters that it has passed it (`EMERGENCY_PASSED <n> [<callsign>]`, recorded with the
  position's name; the callsign where two flights are due), the flight is with this facility again or the mark ends. What
  was passed is what was then known: a detail stated, changed or set back afterwards makes the flight due again. In a
  session with neighbours a unit that carries a designator of this facility is inside it, with a sector config or
  without. A log of rules before 22 keeps the word as said and judges units by the positions alone. A marked flight our controller
  offers to a neighbour is told by this status, which is made by the logged input and is not one of the notices of
  OA-IFC-036, so no number of them takes its place. No message between facilities carries an emergency (OA-IFC-001,
  OA-IFC-003): nothing tells OUR controller of one that a neighbour has when it offers us a flight and has not passed by
  voice. A flight that only squawks its emergency code and was never marked here has no status; a flight untied from the
  aircraft is still the one to be passed. A sender that no console can act as is spoken for by any position of this
  facility. Inside the facility the mark is on the aircraft, so the receiving sector has it from the offer.
  - **Tests.** `a_handoff_out_of_the_facility_is_told_until_the_sender_says_it_is_passed`,
    `a_mark_made_or_moved_onto_a_flight_already_elsewhere_is_to_be_passed`,
    `a_detail_changed_after_it_was_passed_is_to_be_passed_again` (`emergency_session_tests.rs`);
    `a_marked_flight_offered_to_a_neighbour_is_to_be_passed_by_voice` (`tests/interfacility_session.rs`);
    `a_mark_is_not_passed_until_the_sender_says_so`,
    `a_flight_another_facility_has_is_to_be_passed_however_it_came_to_be_there`,
    `a_retag_takes_away_no_pass_that_is_still_due`,
    `a_pass_the_full_table_cannot_hold_is_still_told` (`emergency_marks_tests.rs`).
- **OA-CA-100** The relief briefing lists every marked emergency with its details first, under the special problems
  item, so no cut of its length takes one. A mark off its track names the track it may be, as the list does.
  - **Tests.** `the_marked_emergencies_lead_the_briefing` (`crates/oa-relief`);
    `a_mark_and_its_details_reach_the_relief_and_the_handoff_and_replay_exactly` (`entry_live_tests.rs`).

- **OA-CA-076** A pair has one conflict alert, which is shown only while its pair is in conflict (row w2-72). Two times
  are Avila Labs' own. **Identity, 120 s:** the hysteresis of the session's configuration is `CA_ALERT_HOLD_NS`, equal to
  the look-ahead; a pair that leaves conflict and is in conflict again within it is the same alert, with one start, one
  count of cycles, its grade (which never falls) and its place in the counts and the log; the alert ends in the first
  cycle 120 s after its last cycle in conflict, so a pair in conflict again in that cycle exactly, 120 s after its last,
  is still the same alert (the pair is recorded before the alert is tested for its end), and a pair in conflict after
  that is a new alert. **Display, 3 s:** an open alert is on the scope, in the lists, in the frame's open alerts and
  in the sound proxy only while its pair is in conflict and for `CA_DISPLAY_HOLD_NS`, 3 s, after its last cycle in
  conflict (`ca_alert_shown`), the session's hysteresis before the hold, so a pair at the edge of the limits does not
  flicker; an alert that is open only for its identity is not shown, and is shown again, as the same alert, when its
  pair is in conflict again. The hold only keeps an alert's identity longer, never shorter, and shows it no longer than
  the 3 s hysteresis did. The alert's end is its last cycle in conflict. An alert of which a track is no longer in the
  cycle is kept only `ABSENT_TRACK_HOLD_NS`, 5 s, after its last cycle in conflict, whatever the hold: a pair with a
  track gone is not out of conflict, it is unwatched, and a hold of 120 s would keep an alert for an aircraft that is
  no longer there.
  - **Suppression.** A suppression or acknowledgement is of the alert on the scope and does not outlive it: it ends
    when the alert leaves the scope, 3 s after the pair's last cycle in conflict, as it did before the hold, with the
    reason ALERT CLOSED. The pair in conflict again inside the hold is the same alert, with its original start, its
    grade and its counts, shown again and not suppressed. A suppression carried across a return could hide a loss
    alert, which the fixed rule forbids. Limit, by reading only: coasting can keep a pair in conflict where it would have been out of it for
    more than 3 s. The alert then does not leave the scope and the suppression goes on to its own end, so an alert that would have come
    back unsuppressed stays suppressed until then. An alert-control command that names a pair whose alert is only held is
    refused as naming no open conflict alert.
  - **Open table.** The table of open alerts is full of alerts in conflict now or held. A pair that enters conflict
    while it is full waits, with what its evaluation saw, for the end of the cycle (the pair is evaluated once, so
    a suppression is audited once). There, after every alert in conflict this cycle and every alert the cycle keeps
    alive for a shortfall is known, it takes the place of the held alert with the oldest last cycle in conflict (the
    first of equals), which is finished into the log as if its hold had run out and is counted in `open_evicted`
    (and in `closed`), not in `open_dropped`; so an alert in conflict, or kept alive, is never the one evicted,
    but for one that is there for a later place only (OA-CA-070). When
    every held alert is under the 3 s display hold, the oldest held one is still the one evicted: it leaves the
    scope early, and its suppression ends then. The new pair is dropped and counted in `open_dropped`, as before,
    only when every alert in the table is in conflict now or kept alive, and for a pair lost by the minima of now only when each
    of those is too (OA-CA-070).
  - **Counts.** The raw frame's count of withheld alerts counts every open alert, the held ones included, so it can
    exceed what a shown frame listed; an over-count is the safe direction. The onset ledger of the measurement and the
    other readers of the open table are unchanged and count the held alerts.
  - **Source.** Ours, and the 5 s too: it is the hysteresis of the development configuration and of the core tests
    before the hold, chosen so that a vanished pair closes as it did. On the 17 November 2026 public hour 70% of the 416,538 alerts were re-raises of a pair within
    120 s of its last (OA-REG-103). Neither NTSB AIR-26-02 nor the FAA documents held give a hold. Unknown: what ERAM
    and STARS do with a pair that returns, and whether a controller wants an alert that is no longer in conflict to
    stay for 120 s. Next: ask a controller in the demo test.
  - **Measured.** Post hoc, on the same hour (run 48458097798 of `measure.yml`, the alerts of a pair merged when each
    started within 120 s of the end of the last): 416,538 alerts became 124,734, the loss alerts 39,878 became 22,727
    and none of the 3 s rule's loss alerts was without a loss alert on its pair. The built hold is measured next
    (rows w2-72); until then this is the post hoc figure.
  - **Tests.** Identity: `a_pair_back_in_conflict_within_the_120_s_hold_is_the_one_alert_and_the_hold_ends_it_at_120_s`
    (`crates/oa-ca/tests/ca.rs`, with the return exactly 120 s after the last cycle in conflict),
    `every_profile_and_preset_runs_conflict_alert_with_the_120_s_hold_and_120_s_look_ahead`
    (`tools/oa-regional-session/src/surveillance.rs`). Open table:
    `a_pair_entering_conflict_takes_the_place_of_the_oldest_held_alert_when_the_table_is_full`,
    `an_alert_a_short_cycle_keeps_alive_is_never_the_one_a_full_table_gives_up` and
    `a_pair_that_waits_for_room_is_suppressed_and_audited_once` (`crates/oa-ca/tests/ca.rs`). Display, suppression and refusal
    (`tools/oa-regional-session/src/runtime/transaction_tests/alert_control_tests.rs`):
    `a_pair_out_of_conflict_is_off_the_frame_after_3_s_and_back_as_the_same_alert_inside_the_hold`,
    `a_suppression_ends_when_the_alert_leaves_the_scope_and_the_pair_back_is_shown_unsuppressed` and
    `a_suppression_whose_pair_parted_is_audited_as_alert_closed`.
- **OA-CA-077** An aircraft that reported a vertical rate keeps it for 600 s, the margin round it growing with the age of the report (row w2-72). Where OA-CA-065 gave the
  own rate only while the newest report was at most 25 s old, with a margin growing 500 ft/min each second, the own
  rate is given while that report is at most 600 s old, and the margin round it grows with the age at 386 ft/min each
  second (0.2 g, `AGED_RATE_FPM_PER_S`); the growth term is capped at the default bound of OA-CA-064, so the margin
  can exceed that bound by the base term of OA-CA-065 (the larger of 1,000 ft/min and a quarter of the rate), and the
  range is not always inside the range of no rate; the full bound stays for an
  aircraft that has never reported a rate or whose reports disagree with its altitudes or are fast. The range is
  otherwise that of OA-CA-065.
  - **Source.** Ours. The acceleration is from no standard: the transport-category normal vertical load and a
    flight-test reference were not found. 0.2 g was chosen because on the 17 November 2026 hour it dropped 9 of 17,170
    near alerts and 0.1 g dropped 20; neither dropped a loss alert. Unknown: the vertical acceleration a transport
    aircraft reaches in normal flight. Next: find it in a transport-category certification reference or flight-test
    source, or ask a controller whether a margin this size matches what they expect.
  - **Measured.** Post hoc, on the same run as OA-CA-076 with the rule built in a run of the measurement (0.2 g): on
    top of the hold the loss alerts stay 22,727, none of the hold's loss alerts is without one, near alerts go from
    17,170 to 17,161 (9 near alerts dropped, no loss alert missing) and nuisance alerts from 69,398 to 65,778, 124,734 alerts an hour to 121,486. The built
    measurement of both is next (row w2-72).
  - **Tests.** `the_own_rate_reaches_the_alert_for_ten_minutes_inclusive_and_never_a_fast_one` and
    `what_is_made_of_the_aircrafts_own_report_is_named_and_the_pairs_of_reports_are_measured`
    (`tools/oa-regional-session/src/surveillance.rs`).
- **OA-CA-087** A track whose vertical rate the tracker does not call known, but whose standard deviation is at most 20 ft/s, is given the tracker's own rate plus or minus six deviations as the range of its rate, in place of the default bound (row w4-21). A rate is known when its deviation is at most 5 ft/s (`RATE_KNOWN_MAX_STD_FPS`); between that and `RATE_RANGE_MAX_STD_FPS` (20 ft/s) the row carries the tracker's rate and the half-width of the range (`CaTrack::tracker_rate_q4`, `tracker_half_q4`, steps of 4 ft/min, `ceil(6 * deviation * 60 / 4)` of them, `RATE_RANGE_SIGMAS` = 6), and conflict alert reads the range as `[min(r - m, 0), max(r + m, 0)]`, so the range always holds zero. Above the bound the rate stays unknown and the default bound applies. The tracker's range stands in only for the flat default range, and only when it is the narrower: where the track also has a range of OA-CA-065 or OA-CA-077 (the aircraft's own report) or a raised bound (OA-CA-064), that range stands unchanged, because it is evidence the tracker's rate does not replace and a range that excluded part of it would hide what the report allows (a report of -3,000 ft/min 5 s old gives [-5,930, 0]; a tracker range of 200 +- 2,880 is narrower and would cut [-5,930, -2,680] out of it). The session gives no range for a track whose bound was raised on a fast report, because the tracker's rate is the one that was discarded. The live session (`tracker_rate_range` in `tools/oa-regional-session/src/surveillance.rs`) and the replay of `tools/oa-ppb` (`track_of`) give it by the same function. The row grew from 48 to 56 bytes (4 bytes and 4 of padding; the `bound_fpm` and `report_rate_q4` fields carry a different margin and the flag byte is full), so the size guard of `CaTrack` now says 56. Carried in two new fields and not in the old ones, so that OA-CA-065 and this rule can be compared on one row.
  - **Source.** Ours. The factor of 6 and the bound of 20 ft/s are from a measurement on the Potomac capture (30 January 2025), radar-only fusion, comparing the tracker's rate of each track with the rate of the altitude reports of the aircraft it holds (the one aircraft within 1 NM and 1,000 ft; the least-squares slope of its ADS-B altitude over 5 s either side), by deviation bin (`ppb-run incident --rate-calibration`): rows 24,161 at 5 to 10 ft/s, 3,716 at 10 to 15, 659 at 15 to 20; inside 1, 2 and 3 deviations 72.8, 90.8 and 96.1 % at 5 to 10 ft/s, 80.0, 95.1 and 98.7 % at 10 to 15, 80.1, 99.4 and 100 % at 15 to 20; inside six deviations (widened to hold zero) 99.12, 99.97 and 100 %; inside five 98.66, 99.87 and 100 %, so 6 is the smallest whole factor that holds 99 % in every bin. The truth rate is the slope of altitude reports quantised at 25 ft, so it is itself noisy: over 10 s either side the 5 to 10 ft/s bin holds 99.18 % at six deviations, over 3 s either side 98.99 % (99.58 % at eight). Unknown: the true error of the tracker's rate, since no truth is better than the ADS-B altitude. Next: a capture with a better altitude source (a barometric rate from a flight recorder), or more recorded days. A track the tracker calls known (5 ft/s or less) is itself inside one deviation of the truth only 76.9 % of the time on the same capture (87.7 % inside three), unchanged by this rule.
  - **Measured.** Replay of the Potomac capture with the flags of the incident (the pair's first alert is unchanged, 188 s before the event radar only and 179 s with ADS-B): episodes of other pairs within 10 NM started in the ten minutes before it go from 4,080 to 3,766 (7.7 %) radar only and from 2,655 to 2,407 with ADS-B. The replay gives the aircraft's own report to no row, so every range there is the tracker's. Six deviations is wide (half the range is 1,800 ft/min at 5 ft/s, 7,200 at 20 ft/s against the flat 8,000), so a pair of 2,000 ft is cleared only when the rate deviation is small. Variants, not kept: three deviations 3,418 (fails the 99 % in the 5 to 10 ft/s bin: 96.6 %), a bound of 10 ft/s 3,980. On the three public Reagan National days of 2024 (the clips of `adsblol-pilot`, which carry ADS-B vertical rates, run through `regional-nuisance` on its synthetic conflict-alert preset, minima 9,260 m and 1,000 ft, over the whole clip box, about 10 NM round the airport) conflict alerts raised in the 24 hours go from 5,860 to 5,726 (13 June), 4,722 to 4,682 (12 September) and 4,232 to 4,107 (12 December), 2.3, 0.8 and 3.0 %: an aircraft that reports a rate keeps its own range, which is why the fall is smaller than on the replay. Loss alerts (841, 680, 589) are unchanged on each day and near alerts are unchanged (654, 667) but for one on 13 June (769 to 768): the same pair is alerted 10 s later and for 13 s less, and is judged a nuisance. The nuisance class falls 2,622 to 2,518, 2,128 to 2,081 and 1,913 to 1,828.
  - **Residual risk.** Under 1 % of truth rates at 5 to 10 ft/s are outside the range on that capture (0.9 %, 0.8 % over 10 s), and about 1 % over 3 s. An aircraft whose rate leaves the range inside the look-ahead, that is one whose tracker rate is wrong by more than six deviations, is not alerted where the flat bound alerted it. The range does not apply above 20 ft/s.
  - **Hazard.** HZ-CA-001: a pair that the range wrongly clears loses its alert; the range is wide and holds zero, the bound is 20 ft/s, and the pair's first alert in the capture did not move.
  - **Tests.** `a_range_round_the_trackers_rate_clears_a_level_pair_2000_ft_apart_which_the_flat_bound_alerts`,
    `a_truth_rate_at_the_edge_of_the_range_still_alerts_and_one_past_it_does_not` and
    `the_range_round_the_trackers_rate_holds_zero_and_stands_only_for_the_flat_range_when_narrower` (`crates/oa-ca/tests/ca.rs`);
    `a_track_with_a_rate_deviation_of_6_to_20_ft_per_s_is_given_a_range_of_six_sigma` and
    `a_track_whose_bound_was_raised_on_a_fast_reported_rate_is_given_no_range`
    (`tools/oa-regional-session/src/surveillance/tests/range_row_tests.rs`);
    `a_rate_of_6_ft_per_s_deviation_is_given_a_range_and_the_pair_10000_ft_apart_is_not_alerted` (`tools/oa-ppb/tests/incident.rs`).
- **OA-CA-078** A pair of two aircraft that both report Mode A code 1200 and neither of which has a flight plan raises no
  conflict alert (row w2-72). The pair is still evaluated: it is counted in `in_conflict` and in its own count,
  `untracked_pairs` (pair-cycles, in the cycle's statistics, in the totals and in the whole-NAS report's conflict alert
  row), and no alert is opened, extended or presented for it. Everything else is unchanged: a pair of which either
  aircraft has another code, no code, a code that is not current, or a plan, alerts as it did, and the terrain
  warning and the Mode C intruder alert are not touched.
  - **Aircraft held untracked.** The shell names them for each cycle (`oa_ca::ca_set_untracked`; conflict alert does not
    know why, and the list is emptied by the cycle that reads it, a refused one included, so a cycle that was not
    told runs as before). An aircraft is named when (1) the Mode A code the tracker holds for it is 1200 (octal; the
    code of a track in conflict between two codes at one time is held as none), (2) that code was given at most 36 s
    before the cycle (inclusive; the age a code counts in the radar fusion's own decisions, three scans of 12 s,
    `ADOPT_CODE_AGE_NS`), so an aircraft that has stopped reporting a code is unknown after it, and (3) no flight in
    the flight table claims its Mode S address: a plan in any state, of any centre, a second claimant included,
    since a plan held at all may be the aircraft's. A track keyed by a radar handle, or an address above 24 bits,
    is claimed by no plan. The code is read at every cycle, from the track as it is then: a code that changes
    takes effect at the cycle after the report that carries it, and a plan that joins or ends the same, so a pair
    is left out or alerts at the cycle where it is so, and not before. Without the flight table told to the frame
    (a session outside the runtime) no aircraft is named.
  - **What is not done.** No plan joined is not taken for no plan: the join is incomplete (about 475 of the
    1,284 plans of the measured ZJX hour matched an aircraft), so only a code is not enough, and only 1200 together
    with no plan at all leaves a pair out. There is no configuration switch. An alert open when the pair becomes
    untracked is not extended: it is not presented 3 s after its last cycle in conflict (OA-CA-076) and ends 120 s
    after it, as one whose pair left conflict does; the pair in conflict again as tracked inside that hold is the same
    alert. A pair left out is not an alert whose end is logged, and it is not a closed alert.
  - **Source.** FAA JO 7110.65BB, pilot/controller glossary: CONFLICT ALERT is a warning of aircraft that are, or soon
    will be, in unsafe proximity "between tracked targets (known IFR or VFR aircraft)", and MODE C INTRUDER ALERT is a
    warning of an untracked target with Mode C in unsafe proximity to a tracked target; neither is between two
    untracked targets. Code 1200 is the VFR code of the United States. That a target on 1200 with no
    plan is untracked is ours: the document names no test for it, and a controller may track a 1200 aircraft by
    a flight plan, a data block or a handoff. Unknown: what ERAM or STARS holds as tracked for a 1200 target (an
    aircraft given a data block by hand, a VFR flight following), which the flight table does not show.
    Next: ask a controller what makes a 1200 aircraft tracked, and whether a pair of two VFR aircraft in conflict
    should show at all.
  - **Hazard.** `HZ-CA-002` in the hazard log: two aircraft both on code 1200 with no joined plan come into conflict and no conflict alert is shown.
  - **Residual risk.** An aircraft on 1200 that is IFR, a flight under a plan the table does not hold (the
    plan not received, not matched, or filed under another address), or a VFR aircraft a controller tracks by
    hand is treated as untracked, and a pair of two such loses its alert; one with a plan held is not. The count of
    pair-cycles left out is in every report. The Mode A code is the pilot's setting and may be wrong.
  - **Measured.** 15 December 2026, the same hour before (769ebe1 behaviour) and after, on the same inputs, under
    load (load average 11 to 17). Nationwide (the 19 November 2026 clip, 20:50 to 22:00 UTC, 16,174 aircraft,
    `regional-nuisance`; the clip carries no flight plans, so every pair of two aircraft on 1200 qualifies and these
    figures are the most the rule can remove): alerts raised 151,868 to 150,423 (-1,445, -0.95 %), 804.63 to 796.98
    per hour per 100 aircraft; open alerts per frame, mean 2,857.5 to 2,205.1 (-22.8 %), most 3,126 to 2,466;
    still open at the end 5,618 to 5,058. Of the before alerts, 5,279 have no alert of the same pair within 120 s
    after the change, and 5,203 of them were both-1200 pairs (562 of class loss, 1,222 near, 3,414 nuisance, 5
    unverifiable); the other 76 are pairs whose alerts moved with the changed alerts around them. The alerts
    still counted split differently, so the class counts move both ways (loss 26,535 to 27,402). Alerts the rule
    removed in the loss class are 562, all of them with both aircraft on 1200: the rule's cost is those pairs whose
    separation was lost. One ARTCC with real plans (ZJX, SFDPS 12 December 2026, 15:30 to 16:30 UTC, whole-NAS run
    with the grader's files): 9,900 to 9,074 alerts (-826, -8.3 %), mean open 112.9 to 92.2, most open 309 to 280,
    open at the end 90 to 79; 43,333 pair-cycles in conflict left out as untracked. The run's other outputs: 5,451,351
    track-updates and 10,547,675 pairs evaluated, both unchanged; the frames and safety digests change
    (safety `ebeb5ccf...` to `b1181ac0...`) because alerts changed. Per ARTCC beyond ZJX: not measured, no probe
    here reads the alerts by centre (the facility breakdown is parked work).
  - **Tests.** `crates/oa-ca/tests/ca.rs`:
    `a_pair_of_two_untracked_aircraft_is_in_conflict_and_raises_no_alert` (both, either one, two others, not in conflict,
    three aircraft, the totals), `the_list_of_untracked_aircraft_serves_one_cycle_and_does_not_extend_an_alert_already_open`
    (one cycle, a refused cycle, an alert open before) and
    `the_list_is_sorted_and_what_does_not_fit_is_left_out_to_keep_alerting`. The ADS-B path
    (`tools/oa-regional-session/src/surveillance/tests/untracked_tests.rs`):
    `a_pair_on_code_1200_with_no_plan_raises_no_alert_and_is_counted`, `a_pair_with_any_other_code_or_none_keeps_its_alert`,
    `a_plan_for_either_aircraft_keeps_the_alert_of_two_aircraft_on_code_1200`,
    `a_code_that_changes_takes_effect_at_the_next_cycle_in_both_directions`,
    `a_plan_that_joins_in_the_encounter_takes_effect_at_the_next_cycle`,
    `a_code_not_reported_for_over_36_s_is_unknown_and_the_pair_alerts` and
    `only_the_pair_of_two_untracked_aircraft_is_left_out_not_the_aircraft`. The radar path and the fused path
    (`.../radar_fusion_tests.rs`):
    `the_pair_of_two_aircraft_on_code_1200_is_left_out_on_the_radar_path_and_the_fused_path`. The flight table's
    addresses (`tools/oa-regional-session/src/flight.rs`):
    `the_claimed_addresses_are_those_of_every_flight_held_once_and_sorted`.

- **OA-CA-079** Every net that judges or draws an aircraft in the air reads the track's ground state, and leaves out a track whose
  aircraft reports on the ground (row w2-72). The frame carries a ground column beside the tracks, one byte for each track in its order (`oa_ca::ON_GROUND` for a ground
  report under 15 s old, `GROUND_UNKNOWN` otherwise; the evidence is the session's, OA-REG-022), the field conflict alert
  (OA-CA-016) and the terrain warning (OA-MSAW-002) already read through their own rows. A track held on the ground
  (OA-TRK-453) rests at the place and level the aircraft landed at and would be read as traffic by a net that does not
  look. An unknown ground state is still evaluated, as in OA-CA-016. Per net, with the reason:
  - **Final approach monitor.** Left out of the pair's tracks and counted (`RegionalFinalMonitorPair::on_ground`, those in
    the pair's corridor). An aircraft on the ground inside the corridor has landed or has not left; it is no approach. It
    does not hide the alert of another aircraft in the zone.
  - **Conflict probe.** Not probed and counted (`ProbeCycle::on_ground`): its flight is not active for the cycle and no
    trajectory is issued from a track held where it stands.
  - **Mode C intruder alert.** Not judged on either side, counted `Reason::OnGround`; unlike a controlled track that is
    not judged for another reason it is not kept placed, so no untracked target near it is read as not clear.
  - **Altitude conformance.** The track's memory is dropped, any alert ends and it is counted (the tracks with an assigned
    or interim altitude, `alt_on_ground`): the level of an aircraft on the ground is the field's, not a level to bust.
  - **Route conformance.** The track's memory is dropped, any alert ends and it is counted (`CutoffWork::on_ground`): an
    aircraft on the ground flies no route.
  - **Wake.** Left out of every pair and counted by aircraft as `ON GROUND`, as an aircraft outside the final's altitude
    band is: a wake cue is of an aircraft in the air behind another.
  - **Converging runway display aid (CRDA).** An aircraft in a region and within its altitude limits that reports on the
    ground gets no ghost and is counted, `ON GROUND` in the status row (`Stopped::OnGround`, after the altitude limits and
    before the track flags): a held track on the ground is no traffic on the approach. The wake check reads that stop list
    and names it the same.
  - **Source.** Ours: no document names the ground state a net reads.
  - **Residual risk.** An airborne aircraft whose ground report is wrong (one `ground` altitude string) is left out of
    seven nets for up to 15 s after it, and is evaluated again when a later position or the expiry clears the report;
    every net counts what it left out, so a count that stays high away from an airport is the sign (HZ-NET-STATE-001's
    field indicator).
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Measured.** 16 December 2026, ZJX, SFDPS 12 December 2026, 15:30 to 16:30 UTC (whole-NAS run with the grader's files),
    main (22f0194, with OA-TRK-453, and the two counts below added to its report) and this change, one run each, under load,
    gate PASS on both. Alerts of the nets that did not move: conflict alert 9,068 and 9,068 (open per second, mean 92.14
    and 92.14, most 279 and 279), terrain warning 3,368 opened and 3,368, conflict probe 1,216 and 1,216, final approach
    monitor 3,716 and 3,716, route conformance 17 and 17, level bust alerts raised 2 and 2. One alert set moves: the Mode C
    intruder alert's episodes (a pair newly in alert) 726 on main and 716 here, ten fewer, from the 661 controlled and 9,665
    untracked target-updates left out on the ground. What the nets judged and left out (main, then this change): tracks on
    a final segment 37,655 and 37,645, 10 left out; probe active flights 48,835 and 48,814, 21 left out; Mode C intruder pairs
    formed 10,401,303 and 10,391,014 (-10,289); level bust track-updates held to an altitude 235,983 and 235,867, 116 left
    out; route conformance track-updates put to the check 24,198 and 24,203 and tracks with no flight 696,123 and 696,244
    (the ground tracks no longer hold slots of the table), 10,326 left out. The safety digest is `5a1c257e...f472` on both
    (the conflict alert's open and closed alerts, altitude losses and suppressions are identical; the tracks it hashes carry no
    new field, the ground state is a column beside them).
    The frames digest (the drawn frames, chained) is `0c459078...55e5` on main, `ed74a089...a094` with the ground rule
    alone and `10071e3f...b08d` with the terrain order of OA-CA-074 as well (the only change between those two runs that
    draws). Peak resident 293,028 KiB on main and 293,544 KiB here (292,864 on the run before the ground state became a column; the run to run spread on main was 293,028 and 292,932). The wake
    check and the converging runway display aid did not run in it (no aircraft types, no config).
  - **Pins moved.** `ObservedTrack` stays 48 bytes; the ground state is a column of one byte for each track slot, reserved with
    the session's tables and rewritten each frame (no allocation per frame: the session allocation check at 500 aircraft is
    10 calls and 157,680 bytes a frame, as on main). The session's reserved and prefaulted bytes move by the column's room
    (8,624,608 to 8,624,624, 9,075,040 to 9,075,056; `memory_guard_tests`). The input log's evidence digest, the excerpt's
    output digest and the six text digests of `flight_evidence_cut_leaves_frame_text_and_hashes_byte_identical`
    stand at the values recorded before the rule.
  - **Tests.** `an_aircraft_reporting_on_the_ground_gets_no_ghost_and_is_counted` (`crda_session_tests.rs`),
    `an_aircraft_reporting_on_the_ground_in_the_zone_is_left_out_and_an_unknown_one_is_not`
    (`final_monitor.rs`), `a_flight_whose_aircraft_reports_on_the_ground_is_not_probed_and_gives_no_alert`
    (`tests/conflict_probe.rs`), `a_track_reporting_on_the_ground_is_not_judged_on_either_side_and_an_unknown_one_is`
    (`mci_session_tests.rs`), `a_track_reporting_on_the_ground_holds_no_level_bust_alert_and_no_memory` (`surveillance.rs`),
    `a_track_reporting_on_the_ground_is_not_judged_and_its_alert_ends` (`route_conform.rs`) and
    `an_aircraft_reporting_on_the_ground_is_left_out_of_the_order_and_counted` (`wake_session_tests.rs`).

- **OA-CA-073** A flood of forged tracks cannot take the conflict-alert cycle's time or leave the real aircraft
  unscanned or unevaluated for long. The cycle is bounded in three places, each counted and each shown by the
  degraded state of the conflict-alert net, whose count is every pair and track left out.
  - **Candidate budget.** The table of candidate pairs and the evaluation budget are 140,000 pairs on the scale and
    default profiles (`CANDIDATE_TABLE_CEILING`). The basis is the 17 Nov 2026 whole-US public hour (adsb.lol),
    measured on a GitHub runner: 13,750 pairs a cycle at the busiest cycle (p50 12,385, p99 13,311), every one
    evaluated, none dropped, and the conflict-alert stage 9 ms at that cycle (661 ns per evaluated pair, 724 over
    the whole hour; p50 8.95 ms, max 11.1 ms). 140,000 is 10.2 times that peak. The dense synthetic load of 10,000
    aircraft packs 202,169 pairs and so overflows it; the real hour never does.
  - **Overflow rule.** When the grid finds more pairs than the table holds, every pair with a backed track is kept
    first, nearest first. A track is backed when a flying flight plan holds its address or a radar plot of the address
    lies within 3 NM of its report (OA-TRK-450); the session marks the others `F_UNBACKED`. The room left goes to pairs of
    two unbacked tracks in a fixed rotation by pair key, which starts after the last unbacked pair kept in the cycle
    before. An unbacked pair that stays in range is therefore evaluated within `ceil(U / B)` cycles, where U is the
    unbacked pairs found and B the room the backed pairs leave. U is at most the work budget (1,572,864) and B is at most 140,000, so the
    longest wait is 12 cycles, 12 s at one cycle a second, when no backed pair takes room, and `ceil(1,572,864 / B)`
    when they do. A table full of backed pairs leaves
    no room, the cursor stays, and the unbacked pairs wait until the backed ones fit; this is the cost of the rule.
  - **Alarm.** Every pair left out raises `not_evaluated`, so the net reports degraded with the count while the
    overflow lasts, and reports running in the first cycle in which every pair fits. The rotation cursor is kept
    through that cycle and changes only after a cycle that dropped pairs.
  - **Grid work.** The scan of one cycle may spend 1,572,864 units of work on the scale and default profiles
    (`SCALE_CA_WORK_PER_FRAME`), 6.0 times the 260,420 of the busiest cycle of the real hour (p50 252,777). It was
    8,388,608, which let a flood of stacked tracks spend 320 ms finding 7 million pairs where the 140,000 kept cost
    50 ms to evaluate. Measured on the runner, a 300 s flood of 10,000 forged pairs a second through the regional
    step cost at most 173 ms a frame and 86 ms in the conflict-alert stage (it was 751 ms and about 400 ms).
  - **Per-track limit.** One track's search may spend 6,720 units in a cycle (`TRACK_WORK_CAP`), 10 times the busiest
    track of the real hour (672; p99 512, p50 209). A track that meets it stops, is counted in `tracks_unscanned` and
    carries `F_UNSCANNED`; a stack of tracks on one spot, whose search cost grows with the square of the stack, is cut
    this way. The limit is on a track and not on a cell, because the work is charged to the track that finds the pair.
  - **Rotating start.** A scan that runs out of work starts the next cycle at the first track it did not reach (by
    address, since the tracks change between cycles), so no region is always last. Every track is visited within
    `ceil(tracks x 6,720 / 1,572,864)` cycles, 53 at 12,288 tracks, because each cycle takes at least
    `floor(1,572,864 / 6,720)`, 234, of them. A track whose own search is cut every cycle (a track inside a stack of
    more than 6,720 tracks) is visited but never fully scanned while the stack lasts; it is counted every cycle.
    An open alert on a track left unscanned is kept alive, not ended, and marked, as before.
  - **Not covered.** A real pair inside a forged stack of more than 6,720 tracks is not found while the stack lasts.
    The stack itself is held by the pool of OA-TRK-450 to at most 3,072 unbacked aircraft from one source.
  - **Tests.** `crates/oa-ca/src/cycle_overflow_tests.rs`; the flood through the regional step in
    `tools/oa-regional-session/src/runtime/transaction_tests/step_refusal_tests.rs`, run in the flood-measure job.

## M5 — Minimum safe altitude warning (oa-msaw, tools/oa-msaw)

Build order step 7 of docs/M5_DESIGN.md. `oa-msaw` is a core crate; the shell lookups of terrain,
obstacles and charts cross as plain values. Every configured value is a development value, not an
FAA value.

- **OA-CA-064** A pair with both altitudes known and the vertical rate of one or both tracks unknown is tested
  vertically against a bound on the unknown rate, not horizontally only. An unknown rate lies within plus or
  minus `vrate_bound_fpm` of the `CaConfig`, a known rate is itself, and the relative rate of the pair lies in the
  resulting range. The pair is in conflict when some rate in the range puts it inside the effective vertical
  limit (the volume's minimum plus the coast allowance) while it is inside the horizontal limit: the
  vertical interval of loss is the union over the range of the interval of a known rate, which starts when the
  rate that closes most would bring the pair inside the limit and ends when the slowest closing rate that still
  reaches it would leave it (the end of the look-ahead if the range holds a rate that closes arbitrarily slowly).
  So every pair that a known rate in the range would have alerted is alerted, starting no later; no alert is
  dropped or delayed for a rate within the bound. An aircraft of unknown rate also may have moved since its altitude was measured: the separation is taken as known only to within the bound times the age of that altitude (`CaTrack.alt_age_ds`, tenths of a second rounded up, the track's time less the source time of its newest accepted altitude, not of its newest report of any kind, so position-only reports do not make an altitude younger; the greatest count, `ALT_AGE_UNKNOWN_DS`, when no accepted altitude is held, and for the demonstration engine and the scope replay, which do not carry the time; for an aircraft of known rate it counts with the drift of its rate, below), the pair is tested from the separation nearest level that this allows, and a pair that can lose separation at all is in loss until the end of the look-ahead. The greatest count leaves no vertical information, so the pair is tested horizontally only, as without the bound. The altitude of an aircraft of known rate ages too. Its track carries the drift of its rate in `CaTrack.bound_fpm` (feet per minute, held at 65,535), the larger of three standard deviations of the tracker's rate and 500 ft/min, and its altitude may have moved that drift times the age of the altitude, either way; a pair of two known rates is bounded when that moves anything, is tested from the separation nearest level and in loss to the end of the look-ahead as above, and is not flagged as of unknown rate. This changes the requirement as first written, in which a known rate aged its altitude by nothing and the default bound on the other aircraft had covered for it (ad0f1e/12b290e on the 17 November 2026 hour, 58 s old altitude, rate of 1 ft/min). The 500 ft/min is Avila Labs' own development value, not an FAA value. A rule that made a known rate unknown once its altitude was over 10 s old was measured and is not adopted (OA-CA-065).
  An aircraft that reported a vertical rate of its own is not held to the default bound where its reports say more: when the newest report of an address that carried a vertical rate gave one above what the default covers (1.2 times it, rounded up, is more than the default, so above 8,333 ft/min) and that report is at most 10 s old (`REPORTED_RATE_FRESH_NS`, twice the 5 s of the thinned feeds, so a rate reported once or twice is heard and one older than a manoeuvre lasts is not; the age is inclusive), the track's bound is 1.2 times that rate rounded up (`REPORTED_RATE_MARGIN_TENTHS`, 12 tenths: the aircraft may go on accelerating its climb or descent for the age of the report), in `CaTrack.bound_fpm` (feet per minute, held at 65,535; zero is the configuration's bound, and the bound is never below it). Each aircraft of unknown rate has its own bound, for its range and for the distance it may have moved. The rate is the one the report gave, whether or not the tracker trusted it or accepted the altitude it came with, because the tracker discards a rate that contradicts the altitude trend and an altitude that jumps, which is what a very fast descent looks like in a report: on the 17 November 2026 public hour an aircraft reported -19,264 and -19,840 ft/min on two reports 4.5 s apart, with the altitude at 9,100 ft on both and then 3,400 ft lower, and the tracker held that aircraft at 9,602 ft and a known rate of about 3 ft/min until the report that took it to 5,700 ft, so the default bound, and the rate the tracker trusted, left a loss of separation that the horizontal test alone had alerted 11 s before onset without an alert until the last second. A track with a rate kept this way is therefore given to the alert with its vertical rate unknown, whatever the tracker holds, and with its own bound. This is the shell's choice of what to hand to the alert: the tracker's own estimate is not changed. A report with a rate the default covers removes the kept rate of its address (a newer, slower rate is the aircraft's), a report without a rate leaves it to age out, a restart of the track clears it, a resync report records it and the altitude again, and an older report changes nothing. Only addresses with a rate above the default are kept, in a table pruned at the frame time and bounded by the altitude evidence's size. A new address beyond it has the default bound and is counted in its own counter, `fast_rates_table_full` (the session total, read with `fast_rates_table_full(&Surveillance)`; it is not a field of the frame, whose text the recorded digests hash), apart from the altitude table's `baro_table_full`.
  The rule costs the first seconds of a very fast descent, and 10,000 ft/min is not an FAA value. On the real descent above (-19,264 and -19,840 ft/min) the alert on that pair opened 11 s before onset without the bound, 0 s with the bound alone and 6 s with the bound widened on the reported rate, so 5 s of warning remain lost; this is a known cost of the bound, not recovered here (hazard log, `HZ-CA-001`, HOLES line in OA-CA-064 below). The 10,000 ft/min default and the 1.2 margin are Avila Labs' own development values, fitted to recorded traffic, not an FAA value. When the table of fast rates is full the aircraft has the default bound, so its alert is the one the bound alone gives, 0 s before onset on that descent. A variant that widened only on a second fast report of the same sign within 10 s was measured and declined (run 47667773788 at commit 1d92862): it removed 190 alerts, 187 of them nuisance (0.09 % of the nuisance alerts, 208,539 to 208,352), kept every onset alert, and cost 5 s more of lead on that descent (6 s to 1 s); 5 s of warning on a real close pair is worth more than 187 nuisance alerts.
  HOLES (revisit: true): the 5 s that remain lost on the real 19,000 ft/min descent (a1f109/a9ed9a, 6 s of lead against 11 s on main). The interval of OA-CA-065 cannot recover them, because the loss comes before the first fast report of the aircraft and the interval is given only from a report. Recovering them needs onset detection from the altitude reports themselves, which is not built.
  Residual risk (hazard log, `OA-CA-064`): a rate beyond the bound is not covered. A pair that only such a rate would bring inside the limit, an aircraft of unknown rate closing faster than the bound, is no longer alerted where the horizontal test alone alerted it; the bound is 10,000 ft/min, above the 99.99th percentile of two recorded days (below), and 159 of 1,935,888 pairs of reports on the fitted hour and 3 of 2,276,663 on another day exceed it. The alert still
  carries `RATE_UNKNOWN`, and its `v_eff_ft` is the limit applied. A pair with either altitude unknown keeps
  the horizontal-only test of OA-CA-006, flagged `ALT_UNKNOWN`. `vrate_bound_fpm` must be at least `MIN_VRATE_BOUND_FPM` (2,000 ft/min: at the greatest age, 6,553.5 s, it moves an altitude 218,450 ft, more than the 200,000 ft between the two ends of `MAX_ABS_ALT_FT`, so an unknown age tests no pair vertically for any bound the configuration accepts) and below
  `MAX_ABS_VRATE_FPM`, the bound of what a report may carry, which is not used for this. Adaptation data: the regional session sets 10,000 ft/min (`CA_VRATE_BOUND_FPM`), measured on the 17 Nov 2026
  public hour (run 47627488872 of `.github/workflows/measure.yml`, `regional-nuisance`): the rate of altitude
  change between consecutive reports of one address 4 to 20 s apart has a median of 187 ft/min, a 99th percentile
  of 3,214, a 99.9th of 4,500, a 99.99th of 9,300 and a maximum of 141,750, over 1,935,888 pairs of reports, with
  every outlier counted: 439 beyond 6,000, 274 beyond 8,000, 159 beyond 10,000, 54 beyond 15,000, 21 beyond 20,000
  and 7 beyond 30,000. The default is 7.5 % above the 99.99th percentile; the 159 pairs beyond it are 0.008 % of
  the pairs, and a sustained descent of 8,850 ft/min in the hour is inside it. The rates the reports carry
  (3,376,337 of them) are noisier (99.9th percentile 14,016) and were not used. The value decides how many of the
  pairs at 6,000 ft or more apart that are raised on a missing rate (OA-CA-063, measurement) are still raised. Tested in `one_unknown_rate_is_bounded_and_the_bound_is_met_at_its_edge`,
  `both_unknown_rates_are_bounded_at_twice_the_rate`, `a_known_rate_counts_in_the_bound_of_the_pair`,
  `a_transport_emergency_descent_with_no_rate_is_alerted_and_so_is_its_known_twin`,
  `an_unknown_altitude_keeps_the_horizontal_only_test`, `the_bounded_span_holds_the_span_of_every_rate_in_the_range`
  `the_bounded_prediction_misses_vertically_by_the_rate_that_closes_most`,
  `an_altitude_known_only_to_its_age_widens_the_span_from_the_nearest_separation`,
  `a_stale_altitude_of_an_unknown_rate_track_brings_a_distant_pair_into_the_alert`,
  `the_production_bound_is_10000_feet_a_minute_and_is_met_at_its_edge_through_the_cycle`,
  `a_known_nonzero_rate_on_either_aircraft_shifts_the_edge_by_its_own_amount`,
  `the_age_of_one_tenth_and_of_the_greatest_count_move_the_edge_by_their_own_distance`,
  `a_pair_level_with_zero_or_negative_zero_separation_is_alerted_alike`,
  `every_sampled_rate_and_separation_that_conflicts_is_alerted_no_later_than_the_sample` (a reference that shares nothing with the solver: it samples constant rates across the bound and moves of each unknown altitude across its age, and requires an alert, no later than the sample, whenever one sample conflicts),
  `the_bounded_functions_give_finite_ordered_results_for_extreme_inputs` and
  `the_rate_bound_is_only_for_known_altitudes_with_an_unknown_rate` (`crates/oa-ca/tests/ca.rs`), and
  `each_aircraft_of_unknown_rate_has_its_own_bound` and
  `a_track_bound_of_its_own_moves_the_edge_by_its_own_rate_and_zero_is_the_default` (`crates/oa-ca/tests/ca.rs`),
  `the_age_of_the_altitude_is_that_of_the_altitude_not_of_the_newest_report` and
  `a_reported_rate_widens_the_bound_on_its_aircraft_to_one_and_a_fifth_of_itself` (the round up at each remainder of
  12 r mod 10, the 10 s age, the full table and its own counter),
  `a_resync_report_records_its_altitude_and_rate_again` and
  `a_fast_reported_rate_is_kept_though_the_tracker_rejects_its_altitude` (`tools/oa-regional-session`). The new
  functions (`rate_bound`, `aged_vertical_span`, `predict_bounded`) are not proved: the Kani proofs of OA-CA-018 and
  OA-CA-019 cover the horizontal solver, `vertical_span` and `vertical_miss`, and the bounded functions are covered
  by the reference test above and the finiteness test, not by a proof.
  - Validation of the bound on another day (`regional-nuisance --rates` on the ZAU clip of 15 November 2026, a day
    the bound was not set from): 2,276,663 pairs of reports of one address 4 to 20 s apart, rate of altitude change
    median 230 ft/min, 99th percentile 3,214, 99.9th 4,500, 99.99th 5,625, maximum 12,250; 20 beyond 6,000, 9 beyond
    8,000, 3 beyond 10,000 (0.00013 %) and none beyond 15,000. The 10,000 ft/min of the fitted hour holds there.
  - Measured on recorded traffic (a measurement, not a limit; `regional-nuisance` of OA-REG-084 on the hour and
    preset of the OA-CA-063 measurement; run 47668862777 of `.github/workflows/measure.yml` at commit b71d676, the
    tool on main without the bound, and run 47667496549 at commit 2772fc8, the code of this requirement with the
    bound at 10,000 ft/min, the age of the altitude and the reported rate; the commits after 2772fc8 change
    documents, tests and the place of one counter only). Alerts raised fall from 446,446 to 341,680 (2,948 to 2,256 an hour per 100
    aircraft). Loss 45,803 to 45,787, near 59,369 to 59,301, unverifiable 32,370 to 28,050, nuisance 308,904 to
    208,352 (69.2 % to 61.0 % of the alerts); the coasting share of track-frames is 64.37 % in both. By recorded
    altitude difference at the first second, the alerts at 12,000 ft and over fall from 133,800 to 47,504, those at
    6,000 to under 12,000 ft from 65,527 to 58,046, and those at 3,000 to under 6,000 ft from 52,055 to 49,921. Per
    alert of main, 45,784 of the 45,803 loss alerts have an alert of the same pair that starts no later, 11 have
    none and 8 start later; the alert of main on those pairs was a horizontal coincidence at the edge of its limit
    (diagnosis in the `nuisance-probe.txt` of run 47667496549), so the condition is judged per loss of separation in
    the recorded reports.
  - The widening on a second fast report (run 47667773788 at commit 1d92862), measured and declined: alerts 341,490,
    loss 45,787, near 59,301, nuisance 208,352, unverifiable 28,050; 2,590,170 loss seconds with an alert open (4
    events with more, none with fewer), 20,420 events open at onset and none lost; the alert on a1f109/a9ed9a
    opened 1 s before onset. Against the widening on one report it has 190 fewer alerts, 187 of them nuisance, and
    costs 5 s of lead on the real descent. The reported rate is above 8,333 ft/min in 8,135 of the 3,376,337 reports
    that carry one (5,840 above 10,000 and 3,003 above 15,000).
  - Per loss event (a run of seconds, none 10 s from the next, in which the pair is inside both nominal minima;
    30,521 events and 2,642,756 loss seconds, 6,834 events marked as at the classifier's edge: 2 s or less, or never
    deeper than 90 % of a minimum), run 47667496549 against main without the bound: all but seven events have as
    many seconds with an alert open as main; 2,590,174 loss seconds with an alert open (main 2,590,150), 20,420
    events with an alert open at onset (main 20,419), none with fewer open seconds, none that main had open at
    onset and the code has not. 968 events (786 marked as at the edge) have no alert open in any second in
    either; with the 120 s credit (an alert that had closed up to 120 s before onset counted as a warning, 22,204
    events in both) 8,317 events (1,055 at the edge) have none. The lead of the alert open at onset (seconds from
    its start to onset): median 45, minimum 0, in both; shorter for four events: a2ba7e/abd018 (60 to 57 s, a 1 s
    event at 98.6 % of the altitude limit), a1f109/a9ed9a (11 to 6 s, a 5 s event at 95 % of the altitude limit:
    5 s of the lead warning is lost), a1b212/a32817 (81 to 72 s) and a851e5/ac41ce (121 to 120 s). The credit
    counted to the earliest alert of the chain is shorter for 24 events, 15 of them by more than 30 s or to under
    30 s (the bound removed an earlier link of the chain of alerts; the alert open at onset is the same):
    a4a95a/a5df20 (67 to 20 s, 1 s at 90 %) and adff68/adff8b (314 to 24 s) fall under 30 s.
    Probed at the second main's alert on the pair began (run 47667496549, `nuisance-probe.txt`): the pair was 4,703
    (a2ba7e/abd018), 5,015 (a1f109/a9ed9a), 5,261 (a1b212/a32817) and 10,442 ft (a851e5/ac41ce) apart in altitude
    with one or both rates unknown, and main's alert was the horizontal test alone (`v_eff` not a number); the
    bound alerts when the reported separation closes to where a rate within it reaches the limit, 11 s later for
    a1f109/a9ed9a with the bound alone and 5 s later with the reported rate, which is the lead lost. For
    adff68/adff8b (1,619 ft, rates known) the alert at that second is the same, and the link of its chain lost is
    the one 314 s before onset, at 7,647 ft apart.
- **OA-CA-065** The unknown vertical rate of a track is not held to the default bound of OA-CA-064 where the
  aircraft itself reported one. When the tracker's rate for a track is unknown (the track is coasting between reports,
  or the rate's variance is too high) and the aircraft has an own rate (below) from its newest accepted barometric
  altitude report at most 600 s older than the cycle (inclusive; 25 s before OA-CA-077), and the
  altitudes do not disagree with it (below), the range of the unknown rate is
  `[min(r - m, 0), max(r + m, 0)]` in feet per minute, `r` the own rate and
  `m = max(1,000, 0.25 |r|) + min(386 age, 10,000)` (500 age before OA-CA-077, the growth term capped at the default bound of OA-CA-064), `age` the age of the report in seconds, rounded up to a whole foot a minute;
  the first two terms are equal at `|r|` of 4,000 ft/min, the third is the growth of the margin with the age of the
  report (a rate may be taken up or given up in the seconds since it was reported), and the range always holds zero
  because an aircraft may level off. Otherwise, the range is that of OA-CA-064, `[-B, B]`. The altitude of the
  aircraft may have moved the larger end of the range, in magnitude, times the age of its altitude, as OA-CA-064
  takes it for `B`; for `[-B, B]` the two are the same. The solver takes an asymmetric range as
  `bounded_vertical_span` already did (`rate_range_bound` and `unknown_rate_range` in `oa-ca`); for `[-B, B]` and no
  drift its results are those of `rate_bound`, which the tests compare bit for bit. The reported rate reaches the alert
  in `CaTrack.report_rate_q4`, in steps of 4 ft/min (a rate is rounded to the nearest step, held inside `i16`, and
  `i16::MIN` is none), and the growth of its margin in `CaTrack.bound_fpm`; both are read only for a track whose own
  rate is unknown and which the shell has not widened the bound of, so the widening of OA-CA-064 for a fast reported
  rate is kept. A rate that OA-CA-064 widens on (1.2 times it, rounded up, above the default bound: above 8,333
  ft/min) is never given, because one noisy fast report must not narrow a range.
  The own rate is read from the evidence the terrain warning reads (OA-MSAW-018, `OwnRate`, one table, one
  entry of 16 bytes, so the entry of the table of altitudes stays 20 bytes with its address): the vertical rate the
  newest accepted report carried, or, when it carried none, the rate of the change of altitude from the held
  reference altitude to the newest report, over a span of at least 4 s and at most 10 s. A report older than the
  newest, a newer report without a rate, and a report more than 25 s before the cycle give none. A rate that the
  newest report carried disagrees with the altitudes when the rate of the change of altitude over that span differs
  from it by more than `max(1,000, 0.5 |r|)` ft/min (inclusive); a rate with no span to check it against is given
  unchecked. A rate that disagrees is not given, and the session counts it when the report is taken
  (`rate_disagrees`, a session total apart from the frame, whose text the recorded digests hash). The verdict is
  stored nowhere, it is worked out from the evidence when it is read. The values 1,000 ft/min, 0.25 and 0.5 are Avila Labs'
  own development values, not an FAA value. The 500 ft/min a second and the 25 s are Avila Labs' own, and the hour
  below is the reason for them (row w2-62, `regional-nuisance`, 17 November 2026): over 2,777,225 pairs of consecutive
  reports of one aircraft that both carried a rate and were at least 1 s apart, the change of the reported rate per
  second is 20 ft/min at the median, 380 at the 99th percentile (500 is above it), 1,310 at the 99.9th (the upper edge
  of its 10 ft/min per s bin), 3,680 at the 99.99th and 25,600 at most; by the gap between the two reports the 99th
  percentile is 730 up to 2 s, 230 over 2 to 6 s, 90 over 6 to 12 s and 40 over 12 s. Over all 4,053,960 pairs of
  consecutive reports the gap is 4 s at the median, 20 s at the 99th percentile (25 s is above it), 43 s at the 99.9th
  and 60 s at the 99.99th; 13,371 gaps were over 25 s and 270 over 60 s. Taking the 99.9th percentiles instead, 1,310
  ft/min a second and 43 s with the margin held to what is left of the default bound, was tried on the same hour with
  the default bound at 10,000 ft/min: 477,719 alerts against 416,538, 333,016 nuisance against 272,898 (60,118 more) and
  325,771 with the recorded altitudes 6,000 ft or more apart against 237,057, with the lead on a1f109/a9ed9a still 6 s
  and none of the 20,510 onset alerts of the run with no bound lost either way. It is not adopted.
  Which rows are held and which are unknown, on the same hour (10,000 ft/min default, the report given for 25 s): of
  the 25,989,981 track-frames, the conflict alert read the tracker's vertical rate as unknown in 4,348,439 (16.73 %).
  In 3,489,261 of them (80.24 % of the unknown rows, 13.43 % of the track-frames) the aircraft's own report gives a
  range, the rate it reported with the margin above, held with a margin and not unknown. In the other 859,178 (19.76 %
  of the unknown rows, 3.31 % of the track-frames) the range is the default bound of OA-CA-064: 779,272 (3.00 %) where
  the newest report carried no rate or is older than 25 s, 55,554 (0.21 %) where the aircraft has no altitude evidence,
  11,759 (0.05 %) where the altitudes disagree with the reported rate, 1,080 (0.00 %) where the reported rate is too
  fast to be trusted to narrow the range, and 11,513 (0.04 %) where the bound is widened on a fast reported rate.
  By when the newest report was and what it carried (the same rows, points of the track-frames): 11.83 are 1 to 21 s
  after a report that carried a rate (the tracker takes a rate as known at a standard deviation of 5 ft/s or less, and
  the deviation grows between reports), 1.17 are over 21 s after one, 0.49 are within 1 s of one, 2.98 are after a
  report that carried no rate, 0.20 have no altitude, and 0.05 are the rest. The 2.3 % of time more than 21 s after a
  report is too little to account for them, so the cause is the 5 ft/s rule on the rate's deviation applied between
  reports, and the own rate of the aircraft is what holds most of those rows to a margin.
  Residual risk (hazard log, `OA-CA-065`): an aircraft whose rate changes by more than the margin since its report is
  no longer covered where the default bound covered it.
  Measured on the 17 November 2026 public hour (`.github/workflows/measure.yml`, `regional-nuisance`, each step
  against run 47680617795 of `wip/ca-vbound-2` at a04b88e, which has 341,680 alerts: near 59,300, loss 45,786,
  nuisance 208,539, unverifiable 28,055; 2,590,174 loss seconds with an alert open; 105,550 alerts whose recorded
  altitudes were 6,000 ft or more apart at their first second; 6 s of lead on a1f109/a9ed9a, 11 s on main). The count of
  far-apart alerts is the recorded one only; the tracker's own count was not instrumented in these runs. The five loss
  alerts of 27,406 that were open at the first second of loss on that code and were not at that second on the first
  version of this requirement (a5579d/ab62b1, a6361f/a76d37, ae0078/ae0081, and ad0f1e/12b290e twice) are the bar, none
  to be lost. Each step in the order given (alerts; nuisance; loss seconds; far-apart; onset alerts lost):
  1, the range holds zero (run 47693995540), 299,484; 169,017; 2,590,075; 89,071; five, none recovered.
  1 and 2, a rate must agree with the altitudes (47694001633), 300,961; 170,382; 2,590,093; 89,778; four (a6361f/a76d37
  recovered, it was a reported rate that stayed while the altitude rose).
  1, 2 and 3, the margin grows with age, A = 500 (47694007908), 352,120; 218,548; 2,590,132; 119,146; one
  (ad0f1e/12b290e at the second time, a known rate with an old altitude); A = 1,000 (47694014402), 392,390; 257,792;
  2,590,149; 150,996; none. Growth recovered a5579d/ab62b1 and ae0078/ae0081.
  All four as first written, A = 500 (47694020424), 601,627; 460,628; 2,591,086; 260,107; none; A = 1,000
  (47694026544), 626,879; 485,407; 2,591,087; 280,897; none. Of the two parts of step 4, the drift of a known rate
  alone (A = 1,000, 47695362217) gives 386,631; 258,362; 2,590,957; 151,451; none, and making a known rate unknown
  once its altitude is over 10 s old, alone (47695375563), gives 639,927; 486,955; 2,590,555; 280,737; none, so that
  rule is what multiplies the alerts and is not adopted. The drift alone recovers ad0f1e/12b290e.
  With the report given for 25 s on top of 1, 2 and 3: A = 500 (47695413599) 330,661; 197,356; 2,590,132; 98,513; one
  (the same ad0f1e/12b290e); A = 1,000 (47695388291) 415,237; 279,400; 2,590,149; 171,271; none; and with the whole of
  step 4 and A = 1,000 (47695400886) 731,274; 587,512; 2,591,087; 380,628; none.
  Stacked on the evidence of the terrain warning, with the drift of a known rate and without the 10 s rule, A = 500,
  each in the same order: the rate of the newest report only, within 10 s (47711941614), 364,948; 236,591; 2,590,953;
  118,997; none; the rate of the newest report or the rate of the altitudes, within 10 s (47711948731), 346,493;
  218,968; 2,590,926; 118,730; none; the same within 25 s with a reference altitude held 25 s (47713006946), 325,576;
  198,277; 2,590,920; 98,631; none; and the same within 25 s of the newest report with the reference altitude held 10
  s as the terrain warning holds it (47714111713), which is what is built, 324,509 alerts (5.0 % fewer than
  341,680); near 57,992, loss 41,350, nuisance 197,215 (5.4 % fewer than 208,539), unverifiable 27,952; 2,590,926
  loss seconds; 97,514 far-apart (7.6 % fewer than 105,550); none of the onset alerts lost; 27,315 reported rates
  that did not agree with the altitudes. Before the stacking, the evidence of this requirement alone with a 25 s
  rate and a 30 s reference (47696277263) gave 325,036 alerts and 197,967 nuisance, so the 16-byte evidence loses
  nothing. The rate of the altitudes is what pays, not the reference held longer. The loss seconds are 777 more than
  on a04b88e because alerts merge across gaps, not because new pairs alert: of the pairs with loss, 335 have more
  seconds of loss with an alert open and 9 fewer, and the ten largest differences (a014a8/aaf471 +21,
  a20385/a6977a +17, ae00c6/ae0102 -16, ad0f1e/12b290e +15, ae63d2/ae63da +15, a6977a/12b8298 +15, a862f2/ad0f8b +13,
  a925d6/145dc6e +12, ae0077/ae0085 +11, a68bf4/a9b9bd +10) are 113 of them, each with fewer, longer alerts (five loss
  alerts become three, sixteen become eleven). The lead on a1f109/a9ed9a is 6 s in every run, as on a04b88e (main
  11 s). The first version of this requirement, with none of the four changes, took nuisance to 167,797 (19.5 %
  fewer); the margin that covers the five lost onsets keeps most of that back. The bar of no onset alert lost
  against a04b88e is met only when the margin grows with age.
  HOLES (revisit: true): the lead on a1f109/a9ed9a is 6 s against 11 s before OA-CA-064 and OA-CA-065 landed, and no
  bound at or under 20,000 ft/min recovers it. The 11 s was measured on the code before they landed (8f25595, the
  parent of fb14630, run on the same hour): the alert on the pair opened at 1794950533, 11 s before the onset at
  1794950544, with the effective vertical limit not a number (the vertical test not made), the rate unknown and the
  tracks coasting and uncertain, so it was the horizontal test alone: the earlier lead came from a wide interval that
  also produced the nuisance OA-CA-064 and OA-CA-065 removed. Today the alert opens at 1794950538: followed second by
  second from 20 s before the loss (`nuisance-probe.txt`), the upper aircraft holds a known level rate of 3 ft/min with
  a drift of 500 ft/min and an altitude 4 to 13 s old, the lower aircraft's rate is bounded by its own report, and the
  vertical separation is about 5,000 ft; the most the pair can close at is 2,400 to 10,500 ft/min, which takes 23 to
  100 s to reach the 1,000 ft minimum, and no alert is open at any of those seconds. The descent of the upper aircraft
  (19,264 ft/min) is first reported 6 s before the onset, and its bound is widened to 23,117 ft/min by that report
  (OA-CA-064): the alert opens that second, so the 6 s is when the aircraft's own descent is first reported. To open
  earlier the alert would have to treat a level aircraft as able to close at about 15,000 ft/min before any report
  says so, which no default bound at or under 20,000 ft/min does (15,000 and 20,000 were run: the lead stays 6 s). The
  run with the bound at 59,000 has a lead of 0 s on this pair, not more, because there the 19,264 ft/min report is not
  a fast one and is given as an interval; that run was not traced.
  The default bound stays 10,000 ft/min. Above it, a rate is bounded once it is reported: the widening of OA-CA-064
  on a fast reported rate (1.2 times it; 23,117 ft/min on this pair) is how rates above 10,000 ft/min are bounded.
  Tested in `the_range_of_an_unknown_rate_is_the_reported_rate_plus_or_minus_its_margin` (every
  edge: no rate, level, 3,996 / 4,000 / 4,004 and the negatives, 8,000, one step either side of none, the kept
  bound, the default, the range holding zero, the growth a foot at a time),
  `the_range_form_of_the_bound_is_the_bound_for_ranges_either_way_and_ages_the_larger_end`,
  `the_vertical_span_of_a_range_of_rates_is_loss_exactly_when_a_rate_and_a_time_lose` (a closed form that shares
  nothing with the solver, over 624 cases of separation, range and age),
  `a_reported_rate_moves_the_edge_to_its_own_interval_through_the_cycle`,
  `the_age_of_the_altitude_still_widens_a_reported_rate_interval_by_its_larger_end` and
  `the_altitude_of_a_known_rate_ages_by_the_drift_of_the_track_and_the_alert_is_not_rate_unknown`
  and `a_pair_with_one_unknown_rate_is_counted_even_when_no_rate_can_bring_it_inside_the_limit`
  (`crates/oa-ca/tests/ca.rs`), `the_altitude_of_a_known_rate_moves_its_drift_times_its_age_and_no_other_does`
  (`crates/oa-ca/src/cycle.rs`), and `a_reported_rate_is_kept_in_steps_of_four_and_rounds_to_the_nearest`,
  `the_own_rate_reaches_the_alert_for_ten_minutes_inclusive_and_never_a_fast_one`,
  `a_reported_rate_the_altitudes_disagree_with_is_not_given_and_is_counted`,
  `the_drift_of_a_known_rate_is_three_sigma_with_a_floor_of_500_feet_a_minute` and
  `a_track_of_unknown_rate_carries_the_rate_its_aircraft_reported_and_no_other` (`tools/oa-regional-session`).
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
  and stops hiding at its end time; an inhibition of another net or band hides nothing. An inhibition of
  one track (for a named case), of an adapted volume or of the whole function has no end time: it hides from
  its start, is recorded against its id (with the track's address for a track), and ends only by removal or,
  for a track, when the track drops or the flight's active status ends; an inhibited track does not hide the
  alerts of the other tracks in the same volume, and the whole function hides every alert of the net at any altitude.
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
- **OA-MSAW-018** An unknown vertical rate is predicted as a descent of at least 1,000 ft/min, the conservative side. The shell gives each track the rate it is predicted on: the worst (lowest) of the tracker's rate less two standard deviations of it, and the aircraft's own reported descent times 1.2. Where the tracker's rate is not known (its standard deviation is above 5 ft/s, or it gives none) the first is at most a descent of 1,000 ft/min. The own descent is the vertical rate carried by the aircraft's newest report when that report is at most 10 s old; failing a rate, it is the change of the report's altitude from the one earlier altitude held that is between 4 s and 10 s before it, over that time (the held altitude is the oldest report within 10 s of the newest; when it is older than that, the report before the newest is held in its place, and no rate is derived until it is 4 s old). A reported climb or level rate never raises the prediction. The alert is flagged rate unknown when the tracker's rate was not known, its published rate stays unknown, and the track is counted. The two deviations, the factor 1.2, the 10 s and the 4 s are ours. On the incident recording, with the tracker's rate alone the aircraft that descended to the ground was never cautioned or warned; with this rule its track was cautioned 9 s before and warned 5 s after its last report with the ADS-B reports withheld, and 18 s before and at its last report with them included. Over the whole recording's terrain-covered part, which is a small part of it, the terrain warnings per hour were 8.6 and 11.1 (radar only; with ADS-B) against 8.8 and 10.2 with the tracker's rate alone.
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
  not known is carried as a descent of at least 1,000 ft/min (the prediction of OA-MSAW-018), flagged; an alert open on it is held open.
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
- **OA-MSAW-090** The regional session takes one minimum IFR altitude chart from its MSAW input
  manifest: a `CHART` row naming the file and its SHA-256. The session refuses to start when the
  digest differs, the file is missing or malformed, the chart has no sector, or a ring is open,
  crosses itself or spikes; nothing is repaired. A session without a `CHART` row runs with no
  chart. Each frame publishes the chart's name, digest and sector count, or that there is none,
  with the cycle's below-chart and chart-absent counts. A track below the chart and above the
  alert floor is listed and counted, never alerted (OA-MSAW-057).
- **OA-MSAW-091** A clearance area is refused when it is loaded if any coordinate or radius is not
  finite, a box has its south above its north or its west east of its east, a circle has a negative
  radius, or a polygon has fewer than three vertices. A refused area is left out and counted, never
  repaired, and never reaches a lookup, so no area can make a lookup panic. A session with any
  refused area shows terrain warning degraded, input missing, with the number refused, on every
  frame for the rest of the session.
- **OA-MSAW-092** The regional session builds its airport areas (OA-MSAW-059) and approach corridors
  (OA-MSAW-060) from one FAA CIFP named in its MSAW input manifest by a `CIFP` row with the file's
  SHA-256. The session refuses to start when the digest differs, the file is missing, larger than its
  size limit or malformed, or a named airport is not in it; nothing is repaired.
  - **Reading.** The file is read as a stream, hashed as it is read, and reduced record by record to
    what the areas and corridors need; nothing else is kept.
  - **Corridors.** A corridor runs from the runway threshold along the final approach course to the
    final approach fix, found in the terminal or en route waypoint, navaid or runway tables. When the
    fix is unplaced, under 1 NM out or beyond 5 NM, the box takes the 5 NM length of OA-MSAW-060 and
    the case is counted by reason. The path angle is the lowest coded angle from 2 to 6 degrees in the
    runway end's approaches, else a counted default. A circling-only approach has no runway alignment
    and builds no corridor.
  - **Published.** Every frame publishes the CIFP's name, digest, airports, areas and corridors, and
    each count of what was left out or defaulted. A corridor the net's configuration has no room for,
    or that the core refuses, is counted and not given to it.
- **OA-MSAW-093** A projected path point whose longitude passes 180 degrees (OA-MSAW-015) is carried
  across the antimeridian by whole turns of 360 degrees: east of 180 it is west of the line, west of
  -180 it is east of it, as the conflict alert does for a midpoint. A path never sits on the line
  after passing it, so the terrain and obstacle lookups of its later points are made on the far
  side. A longitude inside -180 to 180 is not changed, so a path that does not cross gives the points
  it gave before, and 180 and -180 stay as given.
  - **Lookups.** The obstacle index and the corridor index treat the columns of longitude as a ring, so a lookup circle or
    box that passes 180 degrees reads the cells on the far side; a longitude difference is taken the shorter way round (the
    corridor hit tests, the obstacle distance, the corridor reach), and the coverage cells of the obstacle files are folded the
    same way. A lookup that does not reach the line is the one it was before. Tested on both sides of the line, in both
    directions, with a seeded sweep of corridors across it against the same corridors away from it. The gap fill of the obstacle
    coverage does not join cells across the line, so a gap there reads as no coverage and is counted, never clear.
    The clearance areas of the regional session (`Area::holds`, `Area::overlaps` in `msaw_provider/floors.rs`: boxes,
    circles and polygons) and the airport areas (`apt_at`) take the longitude difference the shorter way round as well: a
    box, circle or polygon on one side of the line holds and overlaps a lookup circle on the other by the true distance,
    and a polygon with vertices on both sides is one polygon (under half a turn wide). The grid over the clearance areas
    (`area_grid.rs`) has no cell across the line: an area whose box reaches past 180 either way is checked always, and a
    lookup whose box does is the linear scan, so the answer is the scan's.
  - **Limits.** The poles are out of scope: a corridor whose threshold is so near a pole that the width of its box in
    longitude passes 200 degrees has the cells of its box held to that range (`cells_of` clamps the cells at 2,000 either
    way), which is the whole ring, so it is found from every longitude and judged by the exact test; an area or
    corridor that is a polygon of more than half a turn of longitude is not held as one piece. No such corridor or area
    exists in the data this was measured on.
  - **Far side.** The terrain tiles are 3DEP tiles of the western hemisphere only: a point west of
    the line reads its tile, and a point or lookup box east of it has no tile, which is no terrain
    coverage, counted and listed by OA-MSAW-004 and never read as clear. A corridor whose threshold
    lies across the line from a point does not match it.
- **OA-MSAW-094** A session whose MSAW manifest has a `METAR-DIR` row takes the altimeter reports of that folder while it
  runs. Without the row nothing is watched and no frame or log byte changes. The folder is read on the thread a weather
  directory is read on (OA-WX-021): every new or changed file ending `.xml` (IWXXM, one METAR or SPECI) or `.json` (the form
  of the start files) is taken, by name, at most 64 at a cutoff. The bytes go by their SHA-256 into `<log>.metar` beside the
  log, at most 2 GiB, oldest first out. A file that does not parse is refused once it has stood unchanged for two looks; one
  over 8 MiB (256 KiB for IWXXM) is refused unread. Nothing here fetches the files.
  - **Limits.** 16,384 names are looked at; past that the strip says the folder is full, and its writer is to remove old
    files. At 64 files a cutoff, one report to a file, 2,500 stations arriving at once take 40 cutoffs.
  - **Training.** A training session refuses the reports, and so does not start with a `METAR-DIR` row: they are real and
    its traffic is not.
- **OA-MSAW-095** Each file taken is an input of the log, written before the cutoff that uses it: its length, digest, whether
  it was stored, the cutoff's time, the number of reports refused and every report read from it. A replay, a restart and a
  standby apply the record, so need neither the folder nor the store, and have the setting from the same cutoff. The stations
  a session that takes reports holds are part of its whole state (OA-REG-156).
  - **A restart or takeover** reads the folder again: a report already held changes nothing, and a refused one still in
    the folder is counted once more.
- **OA-MSAW-096** A report counts from the cutoff it was taken at. Of a station, the newest observation by its observation
  time counts, so an older one that arrives later does not undo it; a corrected report (COR) replaces the one of the same
  time, and the original arriving after it changes nothing. Refused, and counted with the start files' refusals
  (`AltimeterRefused`, OA-MSAW-083): a report the parser refuses, an altimeter that disagrees with its report text, one dated
  more than 300 s past the cutoff, a second value for a station and time without COR, one of a station with no position,
  one past 8,192 stations, a non-operational IWXXM report, and a setting outside 850 to 1,090 hPa in either form. A report
  refused while the session runs counts for as long as the age limit of a setting from its cutoff and then no more; those
  of the start files stand for the session. The age limit is the start files' (`metar_max_age_s`).
  - **No report inside the limit.** The lowest setting of the last 12 h within 200 NM is used, as before. It is too high
    if the pressure has fallen below all of them, and meanwhile the track is counted `QnhMissing` and the warning reads
    `INPUT MISSING`.
  - **IWXXM.** One standalone report a file, METAR or SPECI, in the version `oa-iwxxm` reads; a bulletin of several is
    refused. No real US message has been tried.
  - **Position.** A station already held keeps its position. A new one takes it from the report: the JSON record's, or the
    IWXXM report's `aixm:ARP` in EPSG 4326.
  - **Bounds.** 64 observations a station, and none more than 12 h older than its newest. A change empties the lookup caches;
    a lookup reads the stations of the whole degrees its circle touches (28 of 2,500 at most, spread over the country). A
    report from all 2,500 at once and then the datum of 10,000 aircraft took 13 ms on a GitHub runner, the test profile.
- **OA-MSAW-097** A session that takes reports says on the status strip, with the other inputs set aside: the reader thread
  ended, the folder or a file of it not read, the folder full and a file not stored. One that takes none says nothing new. A
  refused file or report degrades the net (`AltimeterRefused`) while it counts (OA-MSAW-096).
- **OA-MSAW-206** Every key of the MSAW configuration has a row in `oa_msaw::keys::MSAW_KEYS`, and `msaw_check`
  takes the range of each key from its row (OA-SAF-025). The refusal for a key, its text and the order of the
  checks are those of OA-MSAW-001: a value one step outside either end of a row is refused by the key's name, the
  end itself is accepted or refused as the row says, and a value that is not finite is refused. A bound set by
  another key (warning_s, stale_hold_s, terminal_lookahead_s) is compared with that key by the check.
- **OA-MSAW-207** When the tracker gives an aircraft another key, the terrain warning goes on under the new key.
  `msaw_rename_key` (`crates/oa-msaw/src/rename.rs`) gives the open alert of the old key to the new one with its
  start, peak, worst margin and counts as they were, and keeps the open alerts in address order. Where the new key
  already had an alert, one stands and takes the worst of both, field by field; the join is counted in
  `MsawRenamed::merged`.
  - **Join.** The alert with the earlier start is the base (`start_ns` and the first-cycle position, altitude, rate,
    speed, velocity and ground track); with equal starts the alert of the smaller original key wins (the old key's
    alert if the old key is below the new one, else the alert the new key had). `end_ns` is the later; `flags` the
    union; `cycles` the larger; `peak` the higher grade; `caution_ns` and `warning_ns` the earlier of those that are
    set; `ttv_min_s` the smaller. `worst_margin_ft` is the smaller, and the rest of the worst point
    (`worst_floor_ft`, `worst_kind`, `worst_lat_e7`, `worst_lon_e7`, `worst_radius_m`, `worst_k`, `worst_ns`,
    `worst_flags`, `worst_kinds`, `r95_m`) is that of the alert with the smaller margin (the base if equal). A
    held-open lost-protection state (`end_reason` other than clear) is kept if either alert has it; with both it is
    the reason of the later `protect_ns` (the base's if equal), and `protect_ns` is the later of the two.
  - A terrain alert is one track's, so no alert lies between the two keys and none ends. The planned tracks and
    sample points are made again every cycle and hold no key between cycles. Nothing changes when the keys are equal
    or the new key is zero.
  - **Tests.** `crates/oa-msaw/tests/rename.rs` and the unit tests of `crates/oa-msaw/src/rename.rs`; the session's
    use is OA-REG-100.

- **OA-MSAW-208** A terrain alert is acknowledged when the controller inhibits that aircraft's terrain alerts (row w2-69).
  While an aircraft terrain inhibit (entry kind 53, OA-CA-062) is in force for the alert's aircraft, the frame lists the
  alert with `ack` `ACK_ACKNOWLEDGED` (1), where it was always listed unacknowledged; the alert is not closed by it
  and goes on being listed. The sound of the alert (OA-CA-083) stops, acknowledged, in the first frame it is so
  listed, and the alert is silent while it is. JO 7110.65BB 5-13-2 and 5-14-7 give the inhibit as the controller's
  act on a minimum safe altitude warning; they give no sound. A volume or function inhibit is not an
  acknowledgement of one alert: those alerts are not listed while they stand.
  - **Tests.** `an_aircraft_terrain_inhibit_is_what_acknowledges_its_terrain_warning`
    (`tools/oa-regional-session/src/runtime/transaction_tests/alert_control_tests.rs`).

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
- **OA-TIFF-016** On the real USGS 3DEP 1 arc-second tiles (`OPENATCA_DATA`) every tile is 3612 by
  3612, pixel-is-area, its nominal degree begins on an integer degree at a pixel corner, shared
  borders with the east and north neighbours coincide in position, agree in value to within a metre
  for all but a fraction of a percent of samples, and match far better than the same overlap shifted
  by one pixel. Verified by a data run, not in CI.

- **OA-TIFF-029** Before the elevation array is sized from the declared dimensions, every strip or
  tile must lie inside the file and be able to hold what the declaration needs (at least its
  uncompressed size, or its size over 1032 when compressed, the most DEFLATE can reach); a file of
  a few hundred bytes declaring 8192 by 8192 is refused with a typed error and nothing allocated.
- **OA-TIFF-030** The Orientation tag is honoured by refusal: absent or 1 (top-left) is read, any
  other value is refused with a typed `Unsupported` error rather than placing terrain wrongly.
- **OA-TIFF-081** A Float32 `GDAL_NODATA` sentinel is parsed to f32 and compared with the samples
  in that type, so a sample equal to the sentinel is nodata (`-123.456`, `-3.4028235e38`).
- **OA-TIFF-082** A non-finite sample in a file (+/-infinity) is nodata and counted, and a
  bilinear query next to it answers `NoData`, never a known elevation.
- **OA-TIFF-085** A NaN or infinite double in a tag (pixel scale, tie points, transformation) is a bad
  value at the point it is read, not a coordinate.
- **OA-TIFF-086** A `GDAL_NODATA` text that parses to an infinity (`inf`, `1e999`) is refused; only a
  finite number or the text `nan` is a nodata value.
- **OA-TIFF-089** The GeoTIFF vertical units key (4099) is read: metre or absent leaves samples as they
  are, international foot (9002) and US survey foot (9003) are converted to metres with the exact
  factors 0.3048 and 1200/3937, nodata is matched before conversion, and any other unit is refused
  with `GeoRef`. The vertical datum is checked under OA-TIFF-097.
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
- **OA-DOF-014** A session reads the obstacle zip the FAA publishes. A DOF zip may hold up to 128 entries and
  declare up to 256 MiB in all (inclusive), and one entry, `DOF.DAT`, of at most 128 MiB is read; the published
  national zip of the 27 Sep 2026 cycle (`DOF_260927.zip`) holds 60 entries and declares 172,350,273 bytes, of which
  `DOF.DAT` is 85,395,330. An archive with more entries or more declared bytes is refused naming the limit, as is one
  with no `DOF.DAT`. Before this the limits were 32 entries and 128 MiB in all, and the published zip was refused.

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
- **OA-MVA-015** On the real FAA files (`OPENATCA_DATA/raw/mva`) all 35 messages load with no
  refusal: 423 sectors, 604 rings, altitudes 2,000 to 4,300 ft, and queries at known places answer.
  Verified by a data run, not in CI.
- **OA-MVA-016** On the real files every ring closes, no polygon crosses itself, and there are no
  spikes, zero-area rings or holes outside their exterior. Verified by a data run, not in CI.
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
- **OA-MVA-078** An attribute is matched by namespace and local name: `uom`, `srsName`, `srsDimension`,
  `interpolation` and `indeterminatePosition` are the unprefixed attributes, `id` is `gml:id`, `type` is
  `xlink:type` and `nil` is `xsi:nil`. Any other qualified attribute, such as `x:uom` beside `uom`, and
  any repeat of a qualified name, is refused in either order.
- **OA-MVA-082** Namespace URIs are compared in their expanded form (read with `oa_xml::ns_uri_bytes`), so an
  AIXM, GML, XLink or XSI namespace written with character references loads like the plain one.
- **OA-MVA-083** The ring checks need a number of edge pairs known from the ring sizes (every pair of
  edges of a sector); a sector over `MAX_SECTOR_EDGE_PAIRS`, or a model over `MAX_MODEL_EDGE_PAIRS`,
  is refused with an error before any pair is tested. The real charts are under a quarter of both.

## Runway geometry and occupancy (oa-runway)

`oa-runway` is a library. No product binary runs it; the requirements below hold for the library
alone.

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
  `on_course_clear` and `drift_caution_then_warning`.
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
  - **Tests.** The tests tagged with this ID in `oa-runway`.
- **OA-RWY-017** A prediction report at least 4.8 s old sets the degraded output flag; the 4.8 s value is a
  development threshold, not a statement of facility adaptation. Tested by `stale_prediction_sets_degraded`.
- **OA-RWY-018** A parallel-final pair below its configured minimum separation is refused before evaluation.
  Tested by `close_parallel_finals_are_refused`.
- **OA-RWY-019** A track beyond either longitudinal end of the final-monitor segment is not warned for NTZ overlap,
  and a predicted entry that occurs only after passing the threshold end is not cautioned. Tested by
  `warning_is_limited_to_the_final_segment_endpoints` and `predicted_zone_entry_beyond_final_endpoint_is_clear`.
- **OA-RWY-030** The regional session runs the parallel-final monitor for every pair its adaptation
  names, and shows its results on the scope.
  - **Configuration.** Each pair is prepared at session start. A pair that `oa-runway` refuses stops
    the session start with the refusal reason. An adaptation that names no pair runs no monitor, and
    every frame and the run settings say "not configured". The run settings list each pair and the
    SHA-256 of the adaptation.
  - **Cadence.** The monitor runs at the session's prediction cadence (1.2 s or 4.8 s). A blundering
    aircraft goes from caution to warning with no clear state in between, and the warning holds while
    the geometry does.
  - **Degraded.** An aircraft with no prediction update for more than 4.8 s is degraded on its own,
    marked `L`, and counted on the `FINAL DEGRADED` strip heading while it stays stale. The mark
    clears when its reports resume.
  - **Not monitored, by reason.** While the monitor is degraded and has left aircraft out of the
    evaluation, the strip row under the heading reads `FINAL NOT MONITORED STALE <n> UNCERTAIN <n>
    CAPACITY <n>`: the aircraft left out because their prediction is stale, because their uncertainty
    is above the pair's clearance, and because the segment held more than the core takes in one
    update, summed over the pairs. It is the row of the markers not shown, and with both it reads
    `FINAL +<n> NOT SHOWN; NOT MONITORED STALE <n> UNCERTAIN <n> CAPACITY <n>`. With nothing left out
    the row is not drawn, and the strip is no taller than before.
  - **Uncertainty.** An aircraft whose position uncertainty (R95) is above the pair's adapted clearance
    is left out of the zone evaluation on its own and is never allowed to stop the evaluation of
    another aircraft: the others are judged and alert as usual. The excluded aircraft is marked `L`,
    listed in the frame and counted in the pair's result as not monitored for uncertainty. A value
    equal to the clearance is judged. When the excluded aircraft's uncertainty envelope reaches the
    zone, the pair is reported degraded (never clear); otherwise it stays available. The core's
    refusal of such a row (OA-RWY-016) is unchanged. Tested by
    `one_target_of_unusable_uncertainty_does_not_blind_the_monitor_for_the_others`,
    `an_excluded_target_far_from_the_zone_is_marked_and_counted_but_the_pair_stays_available`,
    `the_uncertainty_limit_is_exact` and `an_excluded_target_is_near_the_zone_out_to_its_uncertainty_envelope`.
  - **Capacity.** When more aircraft than the core takes in one update (256) are on a pair's segment,
    the session hands the core the 256 nearest the landing threshold by along-track distance (ties
    by address) and never refuses the pair. Each aircraft left out is marked `L`, listed, counted in
    the pair's result as not monitored for capacity, and the pair is reported degraded while any is
    left out. Exactly 256 are all judged and the pair stays available. The core's own refusal of
    257 rows (OA-RWY-016) is unchanged. Tested by
    `rows_above_the_core_capacity_are_left_out_farthest_first_and_never_blind_the_pair` and
    `rows_left_out_are_the_farthest_from_the_threshold_along_the_course`.
  - **Display.** The strip heading, the per-aircraft `W` marker and the NTZ band agree in every frame.
    An aircraft that alerts in two pairs is shown once, at the worse severity. Final-monitor text is an
    obstacle to data blocks, and blocks that cannot be placed are counted.
  - **Checkpoints.** A checkpoint of the monitor state is an equal, independent copy that keeps every
    pair, the marker budget and the settings text.
  - **Recorded traffic.** On the development recorded hour excerpt at KORD 27L/27R there is no
    caution or warning, and every stale report gap is reported.
  - **Tests.** The tests tagged with this ID in `oa-regional-session`.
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

## M5 close-encounter record (the offline conflict probe)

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
    - Loss is horizontal separation under 9,260 m together with vertical separation under the pair's
      vertical minimum (1,000 ft, or more by conflict alert's volumes: OA-REG-073),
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
