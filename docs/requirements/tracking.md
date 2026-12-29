# Tracking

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
    so does a second report implying more than 700 kt. Each case is counted. A restart for
    implausibility keeps the first report's time, so reports that never agree cannot keep the
    track open: the window expires from the first report and is counted in `init_window_expired`
    (the count of tracks not shown, OA-REG-037).
- **OA-TRK-012** A silent track is flagged coasting from the first tick more than 3 expected intervals
  after its last update (104 s for a last update at 100 s) and dropped, logged and its slot freed at the
  first tick more than 60 s after it (no tick after 160 s).
  - **Expected interval of a feed** (`tools/oa-regional-session/src/feed_interval.rs`, row w2-62). In the default
    timing profile the regional session reads the expected interval of the surveillance feed it reports on: the
    median gap between the consecutive applied reports of one aircraft, over every aircraft of the feed, in the last 60 s of
    receipt time (one-second slots of 125 ms bins, 0 to 20 s and one for longer), read once a second from at least 100
    gaps, held to 1 to 15 s. The figure is the lower edge of the bin that holds the median, so a feed whose gaps are a whole
    number of eighths of a second reads exactly that (1 s as 1 s, 3.125 s, 5 s) and any other is read at most one bin low. The
    seconds in which the hold changes the figure are counted. With fewer gaps the configured interval (1 s) stands. The
    figure is the feed's and not the aircraft's, so one aircraft fading out cannot teach the scope to expect its own gaps.
    The session's counters give the figure and the hold count (`feed_expected_interval`, `feed_hold_counts`). The Avila
    Labs' own values are the 60 s window (four reports at the longest interval), the 100 gaps and the 1 to 15 s (a gap over
    15 s is a track going away).
    The figure changes the coasting label only: the scope and the counts take a track as coasting after
    `coast_after_intervals` of the feed's figure without a report (`coasting_label`), and nothing is given to the tracker, so
    its confirm window, the decision of a move, the rollback and the uncertain and unconfirmed-move flags read the configured
    interval, or the radar fusion's own, exactly as without the figure. The conflict alert and the terrain warning take a
    track as coasting by the age of its last report against the configured interval (`coasting_by_report_age`), as before.
    Measured on the 17 November 2026 hour (`regional-nuisance`, the interval on and off on the same commit, run
    48279751446): coasting falls from 64.37 % to 29.62 % of track-frames (the figure ends at 3,000 ms, raised to 1 s in 3
    of 3,599 seconds and never lowered to 15 s); the alerts raised (416,538), the nuisance (272,898), those with the recorded
    altitudes 6,000 ft or more apart (237,057), the alert list and the events list are the same, byte for byte, with it on
    and off, and none of the 20,510 onset alerts of the run with the bound at 59,000 is lost. Tests:
    `the_feeds_interval_changes_the_coasting_label_and_nothing_the_tracker_decides` (a thinned feed with a move the gate
    refuses: the tracker holds an interval of its own for no track, and its moves and flags are those of a run without
    the figure) and `a_feed_of_one_three_and_an_eighth_or_five_seconds_reads_exactly_that_and_a_jittered_one_at_most_a_bin_low`.
- **OA-TRK-013** The fixed-rate output is a row per confirmed track at every whole second, one second
  apart; update rows carry the reports' own times.
- **OA-TRK-014** The same measurements give the same output bytes (the output digest and every column are
  equal across runs and across a different table capacity).
- **OA-TRK-015** Capacities are bounded and overflow is counted: reports of aircraft beyond the track
  capacity are refused and counted one by one, output rows past the table capacity are counted, and track
  log entries past the log capacity are counted. A full table refuses new tracks and counts them, and the
  condition is visible to the controller (OA-REG-037: `TRACKS NOT SHOWN <n>` in every frame that has a
  refusal). A flood of fresh forged addresses is bounded by OA-TRK-450: each source's aircraft that
  nothing backs are held to a pool and a reserve of places is kept for aircraft that something backs. The
  limit that remains is stated there.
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
  carries the resynchronization report time and address, uses the horizontal filter state initialized from
  that report and the vertical channel of OA-TRK-414,
  increments the resynchronization count once, and is not duplicated by a later tick. When the
  report is not plausible after the track's last applied position (OA-TRK-342) the row also carries
  `O_MOVE_UNCONFIRMED` and the widened covariance of OA-TRK-347. Current verification:
  `confirmed_in_order_resync_emits_only_its_current_report_row`
  (`crates/oa-track-core/src/tracker.rs:3097-3159`).
- **OA-TRK-414** By default a track resynchronizes after two consecutive rejected reports, each
  plausible after the one before and the last plausible after the track's last applied position.
  A resync restarts the horizontal filter from the report. It keeps the vertical channel and
  updates it with the report when the report's altitude is within the altitude gate of the
  prediction; otherwise the vertical channel restarts and its rate is published as unknown until
  it reconverges. Every offered report is counted in exactly one outcome. On the real-traffic
  excerpt, at most 5 % of applied reports on confirmed tracks lie outside the 95 % radius of the
  predicted position covariance plus the measurement covariance, overall, per age bin and per
  source type.
- **OA-TRK-494** A report after a gap over `ACCEL_MAX_GAP_S` (3 s), whose update moves the speed by over `GAP_SPEED_MPS`
  (20.6 m/s, 40 kt) from the predicted one to over that from the speed of the report's own velocity, leaves the track with
  the report's velocity
  (`h_step`): both models take it with its covariance, and it loses its correlation with position and turn rate.
  Position, turn rate, altitude and the marking of moves (OA-TRK-349) are what they were.
  - **Why.** The position's miss went into the velocity through the covariance, and a report's loose velocity (10 m/s
    where its accuracy is unknown) was accepted and could not pull it back. On the 17 December 2026 hour at five centres,
    117 updates after a gap moved a speed by over 40 kt to one over 40 kt from the report's; 48 conflict alerts named the
    aircraft within 30 s of such an update, one of them right by the aircraft's own positions.
  - **Limits.** A velocity the gate drops changes nothing, and neither does a report without one. A speed the update kept
    is left as weighed, however far the report's is from it. A velocity far enough from both to move the speed by 40 kt
    itself, and still be 40 kt off, is taken whole. Only the speed is compared. So a report with the right speed and a
    wrong heading, or with an old velocity, that comes with a far position after a gap is taken whole, where the filter
    alone would have come nearer. Worked out on a made-up case, not measured (one axis, 30 m position, 10 m/s velocity):
    at 200 m/s after 12 s, a position 800 m ahead with a velocity 60 degrees off gives the filter alone about 229 m/s, 3
    degrees off, and the rule 200 m/s, 60 degrees off; an aircraft that slowed from 200 m/s over 30 s, 900 m short, its
    report still stating 200, gives the filter alone 168 m/s and the rule 200. A source that states velocity less often
    than every 3 s meets the rule at every report.
  - **Tests.** `oa-track` `gap_speed.rs`; `oa-track-core` `hfilter/gap_tests.rs`.

- **OA-TRK-415** CAT048 bytes become radar plots for the radar whose SAC/SIC is in the site table,
  and every record is either a plot or counted under exactly one refusal: unknown source, no
  position, no time, a value out of range, a time outside the session window, or a full output.
  A malformed block is counted with the decoder's error and ends the pass. Range, azimuth, flight
  level and time convert exactly from their CAT048 quanta. A Mode A code or flight level marked
  garbled or not validated is not used and is counted. Decoding allocates nothing per call.
- **OA-TRK-416** A track's speed never exceeds `max_speed_mps`: by default 1,000 kt (514.444 m/s),
  the largest ground speed the DO-260B subsonic velocity field can report.
  - **Repair.** When an update would give a higher speed, the velocity becomes the displacement from
    the track's last applied position over the elapsed time, with its covariance.
  - **Fallback.** When that displacement speed is also over the bound, or less than 0.5 s has
    passed, the predicted velocity is kept and its variance grown.
  - **Count.** Each repaired update is counted once in `speed_implausible`; replaying the same
    report (OA-TRK-040) does not count it again.
- **OA-TRK-417** A large move (OA-TRK-347) whose altitude the vertical gate refused restarts the
  track at the report, as a resync does (OA-TRK-414), and is counted in `moves_alt_restarted` and in
  `resyncs`. A large move whose altitude was accepted stays a marked move.
- **OA-TRK-418** A tentative track keyed by an ICAO 24-bit address, with no radar handle or
  marker, keeps a plausible second report for up to `init_confirm_window_icao_ns` (by default
  60 s, the drop age), so an aircraft that reports sparsely is confirmed; every other key keeps the
  window of OA-TRK-011.
  - **Guard.** The longer window is not used when the report lies within 926 m (0.5 NM, the
    radius the tracker treats as one aircraft) of the predicted position of a confirmed track of
    another address, so a garbled copy of a real aircraft's address does not become a second
    track.
  - **Count.** Each confirmation that needed the longer window is counted in
    `init_window_extended`.
  - **Evidence.** On scored scenarios where a garbled address recurs on a real track in 30% of its
    reports, the window adds no false track.
- **OA-TRK-448** A track whose address or callsign is claimed from two places says so, for 60 s, on its data
  block (OA-DSP-173), and nothing else about it changes: no position, association, gate, alert or output row.
  - **Two sources are not told apart.** A normalized position event carries no source identity (it has the source
    kind and the centre only) and the session gives every ADS-B measurement sensor 1, so two ADS-B sources, two
    receivers or two feeds, cannot be told apart today. The claims below are therefore found from the reports
    themselves, whichever feed carried them. Radar disagreement with an address is `RADAR?` (the
    fusion), and two radars on one radar-only track are `2AC?` (OA-TRK-429, OA-TRK-431); this requirement adds
    what neither covers.
  - **Address, `ADR?`.** A report of the address implies a speed over 1,000 kt and a distance over 1 nm from the
    address's previous report (a jump), and a later report within 30 s of the jump is within 1 nm of the position
    before it (the jump back). The claim lasts 60 s from the jump back. One jump alone is a move and stays
    `MOV?` (OA-TRK-348). Reports are taken in source-time order; a report not newer than the last is ignored.
  - **Callsign changed, `CS?`.** An address reports callsign A, then B, then A again, the second A within 60 s of
    the change to B. One change is normal and is not a claim. The claim lasts 60 s from the return; the block shows
    the address in place of the callsign, as the callsign conflict does, and the tag `CS?`.
  - **Callsign held twice, `CS2?`.** Two addresses each reported the same callsign within the last 60 s, the
    callsign has a usable shape, and the pair is not a formation. A usable shape is an airline callsign (three
    letters, a digit, then up to three letters or digits), a US registration (N, a digit 1 to 9, then up to four
    letters or digits), five letters (a foreign registration without its hyphen) or a military tactical callsign
    (four to six letters, then one to three digits, seven characters at most, such as BLEED31 or FFAB123).
    Anything else is not a callsign for this rule and is counted (`callsign_not_usable`). A formation is two addresses of the US military block
    (0xAE0000 to 0xAFFFFF) within 5 nm (9,260 m, inclusive) of each other by their last reports.
  - **Figures and their sources.** All are ours. 1,000 kt: the repository takes it from RTCA DO-260B, 2.2.3.2.6.1
    (the airborne ground-speed field maximum, `MAX_TRACK_SPEED_MPS`); the paragraph has not been read against the
    standard, so the figure is ours until it is. 1 nm: the distance the tag audit already uses for two places of
    one address. 30 s: inside one confirmation interval (20 s, `ADSB_CONFIRM_WINDOW_NS`) with margin. 60 s: the
    drop age (OA-TRK-012), so a claim never outlives the track it describes. 5 nm: element spacing measured up to
    2.6 km on the real hour, with margin; JO 7110.65 treats a standard formation as one aircraft. The shapes and
    the military block are ours; the block is the US allocation of ICAO Annex 10 Vol III.
  - **Measured on the real 17 Nov 2026 hour** (`regional-identity-measure`, CI run 48276404454): 2 out-and-back
    jumps, 120 track-seconds on 2 tracks; 9 callsign changes back, 540 track-seconds on 9 tracks; 17 callsigns
    held by two or more live addresses in 1,388 reports, of which 5 callsigns (1,152 reports: 00000000, AAAAAAA,
    N, TEST, VFR) have no usable shape and 12 are usable. Of those 12, the pairs within 5 nm on military addresses
    are formations and are left out; `CS2?` is shown 2,464 track-seconds on 9 tracks: N898PJ (456 track-seconds,
    two addresses 593 m apart when found), FFAB123 (1,670 track-seconds, three military addresses first found
    23,336 m apart, so not a formation), GOLD41 (120 track-seconds, 52,946 m apart) and CREEP31 (218
    track-seconds: one of its two addresses, ADFF06, is outside the military block, so the pair is not a
    formation however near).
  - **Flight plans.** Two live flights claiming one address (`C_ADDRESS_TWICE`) give `FP?` on that aircraft
    (`AmbiguousAddress`, OA-DSP-085). Two live flights with one callsign, departure and arrival
    (`C_TFMS_KEY_TWICE`) give the same `FP?` on the aircraft whose address one of them claims, and neither plan
    is drawn: which of the two the aircraft flies is as open as with two claimants of its address, and `FP?` is
    what the block says for that (a plan claims the aircraft and is not shown). The doubt is read from the
    flight table while both flights are live (`flights_sharing_tfms`), not from the conflict log, which is
    bounded and keeps no end time.
  - **Bounds.** The session keeps at most `max_tracks` addresses for the claims and four holders of one callsign.
    An address or holder that does not fit is counted (`refused_full`, `holders_full`) and gets no claim.
  - **Tests.** `identity_book.rs`: each edge of the jump (1,846 m and 1,857 m, 464 and 619 m/s), of the 30 s and
    60 s windows (at, and one nanosecond over), of the change back and of the holders, the formation at 9,251 m and
    9,274 m, and the full book. `identity_claims.rs`: each shape at its edges. `surveillance/tests/identity_claims_tests.rs`:
    eight aircraft reported through `surveillance_event` to a drawn frame, `ADR?`, `CS?` and `CS2?` on the
    blocks of the aircraft that make the claims and none on a formation pair or a placeholder callsign.
    `oa-flight/tests/flight.rs`: `flights_sharing_tfms`; `flight_doubt_tests.rs`: `FP?` for a shared plan key.
- **OA-TRK-449** The 60 s of OA-TRK-418, the longest time a tentative track of an ICAO address waits for
  its second report, is a figure of ours, not one set by a standard. No FAA order, ICAO or EUROCONTROL
  document and no DO-260B paragraph that we have read gives a time after which a first report is
  abandoned. It is the drop age of OA-TRK-012, and 20 s (`ADSB_CONFIRM_WINDOW_NS`) is the plain window
  the live profile takes from readsb's coverage-gap definition.
  - **Reason.** Measured on the real recorded hour of 17 November 2026, 21:00Z (15,139 addresses,
    4,144,535 reports; `regional-identity-measure`, CI run 48258879772 and its reruns): the second report
    of an address came within 20 s for 14,649 addresses, in 20 to 30 s for 103, 30 to 45 s for 80, 45 to
    60 s for 31 and after more than 60 s for 122, and never for 154. A window of 30 s would lose the 111
    addresses of the 30 to 60 s bins that 60 s keeps, and 45 s the 31 of the last bin.
  - **What the measurement does not say.** The 214 addresses with a gap of 20 to 60 s include real
    aircraft that report sparsely and garbled addresses that repeat once; the reports of the two cannot
    be told apart there. The figure is therefore kept at 60 s, not shortened, and a shorter one needs a
    way to tell the two apart.
  - **Limit.** The same 60 s is how long a lone forged address holds a slot (OA-TRK-015, OA-TRK-450).
  - **Test.** `crates/oa-track-core/src/types.rs`
    `the_icao_window_is_the_drop_age_of_sixty_seconds_and_the_live_window_twenty` holds both values.
- **OA-TRK-450** A flood of fresh forged addresses, or of forged tracks that confirm, cannot fill the track table
  so that real aircraft are refused: aircraft that a flight plan or a radar plot backs are never refused for it, and
  what is refused is counted and said on the scope. An aircraft is backed (corroborated, `M_CORROBORATED` on the
  measurement) when the session holds a flight plan for its address that is flying, or when a radar plot of the same
  address lies within 3 nm (`EVIDENCE_NEAR_M`) of the report in the same bucket; a later backed report of a track
  already begun backs it from then on. Everything else is unbacked.
  - **Pool.** A source's unbacked tentative tracks are held to a pool of a quarter of the table (at least 128; a table
    of under 256 places is a test or a toy and has no pool limit and no reserve). A new unbacked address over the pool
    is refused and counted (`pool_refused`); a track leaves the pool when it confirms, is backed or ends. The table
    being full is counted apart (`capacity_refused`) and is checked first. No track is ever ended to make room.
  - **Reserve.** No unbacked address is taken, and no unbacked tentative track is confirmed, while the free places are
    512 or fewer (an eighth of the table for a table under 2,048). A source's pool is therefore the smaller of a
    quarter of the table and the free places above the reserve. Backed aircraft use the reserve and are refused only
    when the table is genuinely full. A refusal for the reserve is counted in `pool_refused`; a track held tentative
    for it is counted once in `flood_held`.
  - **Confirmation bucket.** An unbacked tentative track that has its reports is confirmed with a token of its
    source's bucket: 32 a second, at most 128 saved (kept in thousandths, refilled by whole thousandths so that
    asking often loses no time). Without a token it stays tentative and is counted once in `flood_held`. Backed
    tracks need no token.
  - **Start-up.** In the first 120 s after the tracker's first report the buckets are not asked and the pool limit is
    lifted, because a tracker that restarts mid-traffic is a failover and an aircraft nothing backs must not wait for
    its track: a source's pool is then the free places above the reserve, and a tentative track already holding its
    place is confirmed on its reports without the reserve test (confirming takes no place). Each confirmation made so
    is counted (`flood_bypassed`). The reserve still holds at admission, so a flood that begins with the tracker can
    hold forged tracks only as far as the reserve: the table less 512 places (an eighth under 2,048).
  - **Table sizing.** A table of N places holds at most N - R aircraft that nothing backs (R as above), however few the
    sources: table >= peak + R. The scale profile's 12,288 places hold the 7,300 aircraft of the busiest hour with
    4,476 to spare above the reserve; a table of exactly the peak refuses the last R aircraft that nothing backs and says so (FLOOD HELD,
    OA-REG-037). Past the first 120 s a single source is held to its pool, so more than a quarter of the table
    unbacked needs several sources or a backing plan or plot.
  - **Figures and their sources.** All ours; no standard sets an admission quota for a tracker. 32 a second and 128:
    the births of the real 17 Nov 2026 hour after its first minute were p50 2, p95 5, p99 7, max 10 a second and at most
    36 in any 5 s (OA-TRK-449), so 32 is 3.2 times the peak second and 128 is 3.5 times the peak 5 s. 512 places: 60 s of
    the p99 of 7 births a second is about 420, rounded up. A quarter of the table: the share one source may hold of what
    it can offer. 120 s: twice the 60 s drop age (OA-TRK-012), long enough that every track a restart finds in the air has
    reported twice.
  - **What it bounds.** After the first 120 s a source holds at most 32 x 60 + 128 = 2,048 confirmed forged tracks (they
    live 60 s after their last report), plus its pool of 3,072 of the 12,288 of the session profile, 5,120 in all. That
    leaves 7,168 for real traffic, 210 fewer than the 7,378 live tracks of the busiest real hour. A flood sustained from
    one source at that instant could therefore cost aircraft that nothing backs up to about 210 places, and never a
    backed aircraft one. On the 4,096 table (the default) the same sum does not hold, and only the reserve protects
    backed aircraft there.
  - **Honest limit.** Under a flood that lasts, an aircraft nothing backs (a VFR aircraft with no plan and no radar
    plot) shares its source's pool with the forged addresses and can be refused for as long as the flood lasts. The
    bound offered is for backed aircraft, and for unbacked ones only the share of the pool.
  - **Measured** (`crates/oa-track-core/tests/flood_bound.rs`, `measure`, release build, synthetic reports; newcomers
    arrive one a second for 300 s of attack, half backed; delays are seconds from first report to confirmed).
    On the 12,288 table with 7,300 real aircraft and on the 4,096 table with 3,000, at lone forged addresses and at
    forged addresses with two reports each, 100, 1,000 and 10,000 a second, and both at 1,000: backed newcomers
    were confirmed on their second report, 0.5 s, p50 to max, never 0 not confirmed, 0 refused for capacity, in every
    run. Unbacked newcomers, 12,288 table: lone 100/s p50 0.5 s, max 29.0 s, 4 of 150 never; lone 1,000/s 73 never;
    lone 10,000/s 138 never; pairs 100/s 6 never; pairs 1,000/s 103; pairs 10,000/s 138. Unbacked on the 4,096 table:
    72, 138, 139 never at lone 100, 1,000 and 10,000/s, and 136 to 139 never at pairs. Confirmed forged tracks, most
    live: 12,288 table 1,497 (pairs 100/s), 227 (pairs 1,000/s), 132 (pairs 10,000/s), 172 (both 1,000/s); 4,096
    table 268, 0, 0, 0 (the reserve stops their confirmation). A flood that begins with the tracker, inside the
    first 120 s: backed 0.5 s and never 0 in every run on both tables, capacity refused 0, forged confirmed 722 on the
    4,096 table at most and 4,400 on the 12,288 table (pairs 100/s). Cold start, 7,300 aircraft that nothing backs on
    the 12,288 table (3,000 on the 4,096 table), each reporting every 1, 5 or 12 s from the first second, seconds from
    first report to confirmed. With the pool lifted for 120 s: p50 = p95 = max = 1.0, 5.0, 12.0 s, never 0 (the delay
    is one report interval; every aircraft is tracked within one, the bar being three plus the confirmation reports).
    With the pool and its 3,072 places in force during the window, the same aircraft took p50 2.0, 10.0, 24.0 s,
    p95 3.0, 15.0, 36.0 s, max 3.0, 15.0, 36.0 s, never 0. Without the start-up window at all the 1 s cold start took
    up to 91 s (3,000) and 225 s (7,300).
  - **Measured at the window's end** (`flood_bound.rs`, `measure_start_sweep`, release build, pairs at 100 and 1,000 a
    second for 120 s, 3,000 real aircraft on the 4,096 table and 7,300 on the 12,288 table, an attack beginning 0, 60,
    119, 120, 121, 150, 200 and 300 s after the tracker's first report). Backed newcomers: 0.5 s from first report to
    confirmed, never 0 not confirmed, 0 refused for capacity, in all 32 runs. From 120 s on every run is the same as
    from 300 s: the window's end is sharp (a start at 121, 150, 200 or 300 s gives the same counts as 120 s). Confirmed
    forged tracks, most live, 12,288 table: 1,497 (100 a second) and 227 (1,000 a second) from 120 s on, against 4,431 and
    4,471 for an attack inside the window (0 and 60 s) and 1,566 and 1,226 at 119 s; 4,096 table: 268 and 0 from 120 s
    on, 578 to 1,000 inside it. All are under the table less its reserve, as the **Start-up** text bounds them. Unbacked
    newcomers on the 12,288 table at 100 a second: 15 of 60 never confirmed for an attack from 0 s, 8 from 60 s, 0 from 119 s
    on; at 1,000 a second 44, 44, 29, then 28 from 120 s on; on the 4,096 table 44 to 47 of 60 at both rates (the pool
    shared with the flood, the honest limit above). The skip therefore costs nothing after 120 s and what it admits in the
    window is held by the reserve.
- **OA-TRK-451** No input source can take the whole of a limit that the others share, on any input path, and what a
  source loses to its own excess is counted and shown. Each path below has a per-source rule, or a written reason why
  it has one source only.
  - **Receipt cutoff** (256 critical events, 8,192 in the recorded-hour profile). Every source (surveillance, flight,
    route, weather, adaptation) is guaranteed an equal share of the limit; what sources under their share leave unused
    is lent to the sources over it, level by level, so the places go to the demand no other source can be refused for
    (`cutoff_allowance`, exact at its edges). A cutoff within the limit loses nothing, so every recorded replay is
    unchanged. A source over its share loses only its own excess, the later events of that source, in input order;
    phase candidates are not counted as before. The refused count is kept per source and the source's feed line on
    the scope reads `FEED <name> REJECTED - REPORT TO TECHNICIAN, COUNT <n>` for ten seconds after the cutoff (a worse
    state, slow or lost, keeps its own words). The refusal of the whole receipt remains behind it as the fail-closed
    backstop, for an accounting that lets too many through. Surveillance's share of the cutoff is divided among its
    six sensors in the same way (`max_min_allowance`), so one sensor that floods the cutoff loses its own excess.
  - **Fusion addressed queue.** One source: position events carry no source identity (D1), so the queue cannot be
    divided by source; it is bounded as a whole and sheds in rotation (`pending_max`, OA-TRK-304).
  - **Quarantine.** Per source already: three queues of 128 (`oa-quarantine`, `MAX_PENDING_PER_SOURCE`).
  - **Flight table, route plans, operator queue.** One source each by construction (the flight source, the route source,
    the console): 8,192 flights, 8,192 current route plans, 8 queued operator requests.
  - **Session total of events** (100,000 for a default offline input, up to 10,000,000 in the recorded profile; a
    continuous session has none). Each account is guaranteed a hundredth of the total (`SOURCE_SHARE_DIVISOR`)
    whatever the others send, and surveillance's hundredth is divided among its six sensors, the remainder to the
    first of them, the way the tracker's pools are (OA-TRK-466): flight, route, weather and adaptation 10 of 1,000 each,
    direct ADS-B, ADS-R, TIS-B and multilateration 2 each, other and WAM multilateration 1 each. An account over its guarantee is admitted only while the
    unused guarantees of the others stay free, so one sensor that sends the whole of it loses only its own events
    (past 952 of 1,000, with the 48 held for the others), and every other sensor and source still gets its place.
    A refusal for a share is its own outcome (`SourceShareFull`): that one event is dropped, the cursor is
    unchanged, the input goes on, and the loss is counted per source (`session_source_refused`) and per sensor
    (`session_sensor_refused`). Only the refusal of the whole total (`SessionFull`) ends the input. Where the loss is
    shown: the staging report of the `oa-regional-session` binary has a line `source_share_refused`, the source and
    the count, for each source that lost any; the session and recording paths (the offline session, the recorded
    hour with its preflight and its stream, and the recording parse that sets rows aside) drop the event and add it to
    the rows refused but not listed, which their runs report, without the split by source; the recording parse
    without a set-aside list has nowhere to count it and still stops. Events that carry no position (ground status,
    feed state, emergency status) are counted under direct ADS-B: a stated limit. Ours: a hundredth, not an equal
    fifth, because the sources differ greatly in size (one surveillance feed is most of an hour) and a larger
    guarantee stops a single-source input reaching its own cap; the share is a floor, and the rest of the total is
    lent, as the cutoff's is.
  - **Not divided, and why.** The radar rows file (8,388,608 rows), the radar sites file (4,096), the SCDS frames
    (4 MiB each) and the STDDS parser (64 unknown fields and 4,096 source ids per message) are limits on one file or one
    message from one source: there is no second source in the same limit to take from. Tracker updates made directly
    (`tracker_update`) are bounded by OA-TRK-450.
  - **Tests.** `oa-regional-input` `session.rs` (`cutoff_allowance` at its edges and over 20,000 random demands; the source
    shares of the session total: 952 of 1,000 for a sensor alone, 10 for each of the other four sources and 2 or 1 for
    each of the other five sensors, one refusal counted for the sensor and for the source and four for the later ones, the
    last meeting the whole total instead; `one_sensor_flooding_leaves_every_other_sensor_its_share`);
    `oa-regional-session` `main.rs` (a flood of 1,000 surveillance rows on a cap of 1,000 followed by an adaptation row:
    the run completes with 953 events, the 48 refused are reported for surveillance and the adaptation row is admitted);
    `oa-regional-session` `step_refusal_tests.rs` (a flood of 5,000 positions beside one route item takes 255 and 1, the
    feed reads rejected with 4,745, then live after ten seconds; one over the limit takes 256 and says 1).
- **OA-TRK-434** The guard of OA-TRK-418 gives the same answer, and finds the same confirmed track,
  as predicting every confirmed track, while it predicts only those that could be within 926 m.
  - **Bound.** A confirmed track is passed over only when the report lies farther than 926 m plus
    twice a proven bound on how far the track's prediction can move from its first model's position
    in that time (the speed of the fastest cubature point of each model, the position spread, and
    the mixing, as derived at `h_reach_m`), plus 1 m. Any non-finite value, a negative time step or
    variance, a time step past the drop age, or a single-model comparison filter is predicted in
    full.
  - **Evidence.** Both ways agree on 60,000 random filters (turning, accelerating, coasting to the
    drop age, singular and huge covariances), on a 1,600-aircraft scene with 500 garbled addresses,
    and on 10,500 tracks with 700 garbled addresses (7.0 million passed over, 0 differences). Test
    builds run both ways on every call.
  - **Work.** On the busiest minute of the real whole-US clip the guard's worst event fell from
    10.2 ms to 2.5 ms, and the 99th percentile of the step's event stage from about 27 ms to about
    13 ms. Tracks passed over and tracks predicted are counted per step.
- **OA-TRK-436** The tracker keeps the slots of its confirmed tracks in one ascending list, changed at every
  change of a slot's state (a track confirmed, dropped, ended, restarted by a late report or rolled back), and a
  tick, a snapshot, the guard of OA-TRK-418 and the list of live tracks visit that list and not every slot. The list
  always equals the slots found in the confirmed state by a scan of all of them, and the rows, their order and
  every count are those of the scan. A row is computed from the track's filter where it lies: only its
  reacquisition mark is written back, and a snapshot writes nothing.
- **OA-TRK-443** A fusion gives a radar-born track the address its aircraft broadcasts, by either of two rules, and by
  no other but the radar's own: a radar that sends plots of two scans, which the track took, again with one
  24-bit address that no track has, gives the track that address (OA-TRK-088), under the limits of room and with the record below. The
  adoption is off in `fusion_new` and `fusion_new_network`; `fusion_set_addr_adopt(f, true)` turns it on and keeps
  what it already holds, `false` drops it. The two rules rest on the 24-bit address in the ADS-B report; the Mode 3/A
  code and the altitude only confirm it, and a code alone never joins, takes or retires anything.
  - **Consumer.** Each adoption and retirement is a record (below) that the consumer reads and empties at least
    once a minute of data. A consumer that does not read it is not harmed: once 32 records are held the next
    adoption or retirement is refused and counted (`adopt_log_full`), and the fusion behaves as with the adoption
    off. `ppb-run` turns it on and empties it each minute. The feature is off by default and does nothing in
    production until a consumer drains the record each minute of data. OA-TRK-440 gives the
    identity-unconfirmed flag after 15 s of ADS-B silence; it is a flag, not a hand-back to a radar key. No
    consumer may enable the adoption before OA-TRK-440 is on main.
  - **Taking the address.** A tentative track in the gate that is not known to differ in code or altitude also
    blocks, since it may be the aircraft. An ADS-B report for an ICAO address that has no live track, with a discrete Mode 3/A
    code and a Mode C altitude, is compared with every live track in whose gate it lies (`ADOPT_CHI2` 9.21 on the
    summed covariances, and no farther than `ADOPT_MAX_M` 1,852 m). Each such track is one of three. A candidate is a
    radar-born track whose held code equals the report's, with no conflict mark and given within
    `ADOPT_CODE_AGE_NS` (36 s, on either side) of the report, and whose Mode C is within `ADOPT_ALT_FT` (300 ft)
    of the report's. A track whose code or altitude is known to differ is excluded. Any other track is a blocker:
    its code or altitude is unknown (none, shared such as 1200, in conflict, older than 36 s, or no altitude), or it
    is an address track that agrees. A track of any key counts, so a formation partner's address track in the gate
    blocks. With no candidate nothing happens. With a blocker nothing is taken and the case is counted
    (`adopt_blocked`). With two or more candidates nothing is taken and the case is counted (`adopt_two_or_more`).
    With exactly one candidate and no blocker it takes the address as its key (`tracker_rekey`: filters,
    confirmation and history are kept) and the report is applied to it, so no second track starts. Plots decided
    for the old key before the change in the same bucket go to the address. The plot freshness of the key moves
    with it; the hold run and the code-conflict and radars-split records of the old key are dropped, and the
    tracker's marks for the last two cleared.
  - **Retiring into the address track.** A plot that association finds ambiguous (a competitor within
    `AMBIGUITY_MARGIN`) is read for its competitor. The pair of the plot's two tracks is followed when they are a
    radar-born track and an address track (ICAO, not the non-ICAO bit), no third track is in the plot's gate, the
    plot lies within `ADOPT_MAX_M` of each of the two tracks, the address has had an ADS-B report within
    `ADOPT_ADSB_AGE_NS` (15 s, on either side; the silence after which OA-TRK-440 marks an address track
    unconfirmed), their held codes are one discrete code with no conflict mark, each given within 36 s, and their
    Mode C altitudes are within 300 ft. After `ADOPT_RUN` (3) such plots at three distinct times that span at
    least `ADOPT_MIN_SPAN_NS` (4.5 s, which guards against one scan seen by several radars at once; it does not
    prove independent scans, see Holes), with no disagreement in between and no gap over `ADOPT_PAIR_AGE_NS`
    (36 s), the pair is ready. At the end of the bucket its evidence is read again at the bucket's time: the last
    agreeing plot not older than 36 s, the ADS-B report of the address within 15 s, the two tracks' predicted rows
    agreeing on code and altitude as above, and lying within 1,852 m of each other. If all hold, the radar-born
    track ends (`tracker_retire`; its track-log reason is the existing "dropped") and its plots go to the address
    track from the next bucket; if not, the pair is dropped and counted (`adopt_retire_refused`). A plot of the
    pair that disagrees on code or altitude, or that has a third track in its gate, forgets the pair. At most
    `ADOPT_PAIRS_MAX` (48) pairs are followed; a full table drops pairs older than 36 s, and a pair that still does
    not fit is counted (`adopt_pair_full`).
  - **Never.** A radar track never takes an address that has a live track (a report of such an address goes to
    its own track and nothing else happens); nothing is taken or retired across a code that differs, is absent,
    is not discrete (1200, 7000, 1000, 2000, 7500, 7600, 7700 and every other code ending in 00), is older than
    36 s or carries a conflict mark; nothing across an altitude difference over 300 ft; a non-ICAO address is never
    taken; nothing is retired into an address whose ADS-B has stopped.
  - **Audit.** Each adoption and each retirement is one `AdoptRecord` (time, kind, the radar key, the address, the
    radar ordinal, the times of the radar track's first plot and of its confirmation), read with
    `fusion_adoptions` and emptied with `fusion_clear_adoptions`; at most `ADOPT_LOG_MAX` (32) are held. A full
    record refuses the next adoption or retirement (the track keeps its radar key, the pair stays followed) and
    counts it. A consumer that keys data by a radar key (a handoff, an alert, a controller note) reads the record
    to move it to the address: the fusion keeps the mapping and owns none of those data. The track's output rows
    change key at the adoption, and the radar key's last row precedes the address's first row.
  - **Bounds.** A bucket makes at most `ADOPT_SCANS_PER_BUCKET` (32) searches for a new address and reads at most
    `ADOPT_PAIR_READS_PER_BUCKET` (16,384) pairs for competitors; beyond them it skips and counts
    (`adopt_scan_deferred`). The tables are made when the adoption is turned on (the followed pairs, the record,
    and the keys taken in one bucket, `ADOPT_RENAMES_MAX` 4; a bucket that has taken that many refuses the next
    and counts it in `adopt_renames_full`), about 2.5 KB, counted in `fusion_network_owned_bytes`; none grows.
    Each is bounded by its own constant, not by the capacity a vector happened to get. The bounds are about twice
    the most seen on four real recordings, read with `ppb-run` with the record emptied each minute: Knoxville
    (179,109 ADS-B reports) 17 pairs followed at once, 1 key taken in a bucket, 7 records in a minute; Sarasota
    (238,790 reports) 14, 2 and 13; two Potomac hours of 12 radars, which have no ADS-B, 0, 0 and 0. The
    10,000-aircraft synthetic load has no radar plots and makes no fusion, so it makes none of them. The most are
    read back as `adopt_pairs_peak`, `adopt_renames_peak` and `adopt_log_peak`.
  - **Identity unconfirmed.** An adopted track is address-keyed, and OA-TRK-440 marks an address-keyed track
    `O_IDENTITY_UNCONFIRMED` when its address has had ADS-B reports and none for 15 s. That rule reads the
    fusion's ADS-B record of the address (`last_adsb_ns`, `adsb_n`), which the adopting report creates, and not the
    range of the key, so an adopted track whose ADS-B stops is marked like any other.
  - **How this squares with OA-TRK-323.** OA-TRK-323 says that proximity and equal, absent or conflicting Mode A
    codes never establish duplicate aircraft identity. Neither rule here uses proximity or a code to establish
    identity. The identity is the address the aircraft broadcasts (the report names it); proximity, a code and an
    altitude that agree are the conditions under which the radar track is accepted as that aircraft's, and any
    other live track that may be the aircraft stops it. The anonymous radar hypotheses of OA-TRK-323 are otherwise
    unchanged: a candidate is never cancelled, merged or suppressed, a track that has no ADS-B counterpart keeps
    its radar key and its flag, and a radar track is retired only into an address track that its own plots and the
    address's reports both keep within one gate, on fresh evidence.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry ADDR-ADOPT-SCAN-INDEPENDENCE). The
    4.5 s span does not prove that the three agreeing plots are three scans: three radars with offset scan phases
    can span 4.5 s inside one 12 s period. Count distinct scans of one radar, or require a span of at least
    12 s.
  - **Known limit.** An aircraft with no ADS-B track on one discrete code, close to an aircraft with an address
    track on the same code and altitude, can be taken for the same aircraft by the second rule when the radar sees
    only one of them in the gate; its radar track is then retired and its plots go to the address track (a lost
    track, shown as the other's). The third-track, freshness and agreement conditions reduce this and do not
    remove it.
  - **Measured.** On two public NTSB radar recordings (a Knoxville file of 12 April 2024 and a Sarasota file of
    17 February 2023, three radars each and an ADS-B source, 1.2 and 0.5 million radar plots), with the ADS-B
    reports included, `ppb-run` of 6 December 2026, the adoption off against on. Knoxville: scoring points with a
    duplicate 18,975 to 6,049, aircraft with a duplicate 189 to 181, duplicate tracks (scorecard) 247 to 225,
    identity swaps between strong runs 14 to 8 (any change between runs 35 to 29; the scorecard's own count 35 to
    31), incorrect identity 0 of 30,288 updates to 2 of 30,288 (limit 0.10 %), position error of the primary track
    median 17 m, 95th percentile 56 m, 99th percentile 88 m to 86 m, tracks made 5,255 to 5,504; 144 addresses
    taken and 335 radar tracks retired, 11 reports with two or more candidates. Sarasota: scoring points with a
    duplicate 12,450 to 2,922, aircraft with a duplicate 202 to 185, duplicate tracks 273 to 234, swaps between
    strong runs 27 to 11 (any change 81 to 41; scorecard 115 to 93), incorrect identity 13 of 37,943 updates to 8
    of 37,943, position error median 19 m, 95th percentile 69 m, 99th percentile 150 m to 147 m, tracks made 1,208
    to 1,444; 93 taken, 318 retired, 4 with two or more candidates, 18 reads of competing pairs skipped at the
    bucket limit. The rise in tracks made shows that retired tracks are made again by a radar whose plots the
    address track does not take; the cause is a lag of each radar's plots behind its ADS-B reports, measured
    separately, and is not resolved by this requirement.
  - **Evidence.** The tests of the address adoption (`crates/oa-track/src/shell/fusion/addr_adopt_tests.rs`) take
    each condition on both sides: the code the same, different, absent, not discrete, in conflict and 36 s old
    and a nanosecond more; the altitude at 300 and 301 ft either way; the gate at the smallest offset that
    flips chi-square 9.21 and the distance 1,852 m, in both paths; one, two and no candidate; a second address
    track in the gate with the same code, another code, another altitude, no code, a shared code and no
    altitude; an address that has a track; a non-ICAO address; the count of three plots against two, the same time
    twice, spans of 4.5 s and a nanosecond less, a gap of 36 s and one nanosecond more; the third track in the gate
    of the plot or in the gate of another plot; the ADS-B age of 15 s and a nanosecond more, before and after the
    decision; the recheck at the bucket's time, for age, ADS-B, code, altitude and distance; the pair table full;
    the work limits at, below and above; the record and the bucket's keys at their bounds; and the switch,
    default off, on again keeping the tables, and off.
- **OA-TRK-445** A radar's registration estimate starts with a prior spread of 75 m in range and 0.12 degree in azimuth
  (`REG_PRIOR_SIGMA_RANGE_M`, `REG_PRIOR_SIGMA_AZ_DEG`), and that spread is added to the noise of every plot of the radar
  until references have narrowed it; a radar with no reference keeps it, because the plots of a radar that has not been
  checked against ADS-B carry a bias nothing yet bounds. The prior is ours, from 20 radars of four STARS recordings
  (Knoxville 3, Sarasota 3, Potomac 14 in two recordings; a fifteenth Potomac radar, NHK, took no reference): the
  estimator's range and azimuth biases, largest 150.0 m (QBE, Potomac B; 136.4 in A) and 0.2216 degree (RIC), set the
  sigmas so that the largest sits at 2 sigma, rounded up: 75 m and 0.12 degree (it was 250 m and 0.25 degree, an
  assumption). The biases found, range m / azimuth degree, the two Potomac recordings A / B: Knoxville TYS 11.0 / -0.0095,
  QRV -109.4 / -0.0335, QRI 9.3 / 0.0525; Sarasota QFN 11.9 / 0.0032, SRQ 29.3 / -0.0033, TPA -31.9 / 0.0106; Potomac
  ADW -6.3 / -0.1175 and -7.3 / -0.1300, BAL -0.8 / 0.0037 and -0.7 / 0.0027, CHO 84.2 / 0.0560 and 91.8 / 0.0615, DCA
  -11.2 / -0.1756 and -8.8 / -0.1920, IAD -28.6 / -0.0938 and -25.1 / -0.1071, MDT -30.2 / -0.1195 and -17.1 / -0.1172, MRB
  12.1 / -0.0488 and 4.3 / -0.0478, NYG 11.5 / -0.1954 and 16.9 / -0.1984, PHL 51.7 / 0.0025 and 38.4 / 0.0108, QBE 136.4 /
  -0.0160 and 150.0 / -0.0176, QBN -87.3 / 0.0334 and -83.0 / 0.0365, QIE 72.0 / 0.0302 and 66.7 / 0.0305, QPL -97.1 /
  -0.0057 and -86.5 / -0.0043, RIC -4.8 / 0.2187 and 9.9 / 0.2216. Twenty radars are few and the table holds the recordings'
  radars only.
  - **Widening.** With the 75 m prior the gate on a reference (four sigma, about 300 m and 0.65 degree) refuses a radar
    biased beyond it for good. While a radar has taken no reference and is not suspect, `REG_WIDEN_AFTER_GATED` (20) refused
    residuals of references on one axis, all on one side with no limit of time and none on the other side between
    them (a consistent bias, not noise; a residual on the other side restarts the run, one inside the gate on that axis
    leaves it as it was; a take-back of a suspect estimate clears the runs), widen the prior of that axis one step: sigma times 2,
    at most 250 m and 0.25 degree, the earlier prior, whose gate is about 1 km and 1 degree. The refused residuals are those of the
    estimator's own gate and those of Mode S plots the wide gate of the association refused (`HARD_GATE_CHI2`; the reference
    must be eligible); a radar that is refused 20 more at the largest raises `RegState::not_converging` (counted in
    `not_converging_events`, cleared when a reference is taken), shown on the scope as `REG NOT CONVERGING <radar> <count>`
    (`FeedState::RegistrationNotConverging`, `registration_notice` of the replay adapter, `REGISTRATION_NOT_CONVERGING_<n>` in
    the session's logs). A radar whose suspect estimate is taken back is not converging again only after a new run
    at the largest prior, since the take-back restores the estimate and clears the runs. The 20 is a guess: no radar of the four recordings was widened. The widening takes no reference by
    itself: a reference is still taken only when the references agree, are stable and pass the gate. A single reference
    that tells a consistent lie can widen the prior (its refused plots are all on one side); that costs the updates the
    earlier prior cost and nothing more. In the registration scenario of `fusion.rs` a true bias of 400 m with 0.8
    degree, of 700 m and of 1,200 m (plots with addresses) are learned to within 5 m and 0.005 degree after one, one and two
    widenings; a bias of 2 km widens twice, takes no reference and raises not converging.
  - **Measured.** With the earlier 250 m prior a Sarasota radar with registration on and nothing applied (no reference
    taken in the scored pass) had a 5 NM update probability of 0.376 against 0.624 with registration off; with the
    prior removed (zero spread until a reference) it equalled registration off and one conflict-alert calibration pair
    was 11 s later than its reference, over the 10 s bound; with this prior the calibration holds (below).
  - **Conflict alert.** The calibration of `oa-cov-check` (round 4) draws each radar's bias from this prior and keeps its
    bound (no violating pair missed or warned of more than 10 s after the reference): the worst of 1,440 pairs is 8 s
    later. Reported, not bound: at twice the prior none missed, the worst 8 s later, none later than 10 s; with the first
    radar fixed at 300 m (beyond the gate of the prior) and the others drawn from it, none missed, the worst 8 s later.
  - **Spoofing.** A lie told by a majority of references from the first report, one amount for all: up to about 400 m it lies
    inside the gate of the prior and is learned in full (the estimate is pulled by almost the whole lie, 100 m to 390 m in
    the scenario; with the 250 m prior the learned band was up to about 800 m); at about 410 to 450 m it is learned,
    raised suspect and taken back, with one ghost track more than registration off (7 against 6); at 550 m and more it is
    refused (no reference taken, nothing published) and a refused lie cannot widen the prior beyond the 1 km gate of
    the largest. These are holes, `REG-FIRST-LIE-BAND` in the hazard log (`revisit: true`), with the revisit
    triggers: any facility whose estimated bias exceeds the largest of the table (150 m, 0.2216 degree), or any radar that raises
    not converging. A second, `REG-UNADDRESSED-NO-WIDENING`: a radar whose plots carry no Mode S address meets the widening
    only through the association gate, which a bias of about 550 m or more keeps from applying a plot to its reference, so
    such a radar takes no reference and says nothing. The scenarios of OA-TRK-074 that tell the lie after two minutes of
    honest reports keep the honest estimate.
  - **Hole: the banners have no session caller.** `registration_notice` builds the banners of suspect and not converging
    for a fusion's radars. The regional session runs the fusion only in a run given `--radar-fusion` (OA-REG-098), and
    raises these banners only with `--radar-registration` too, which no run has exercised end to end;
    `FUSION-SESSION-HOLES` in the hazard log (`revisit: true`).
  - **Hole: registration on, the live cards.** Registration is off by default in the `oa-ppb` card and the byte-identical
    off path is unchanged by this prior. With registration on (ADS-B sigma 10 m), the four recordings against the
    same tree with the earlier 250 m prior: position median and p95 are better on all four, longer swaps are lower on three,
    and the Sarasota swaps over 12 s and duplicates are lower, but the 5 NM update probability is 2 to 4 points lower
    (Knoxville 0.979 to 0.957, Potomac A 0.939 to 0.918, Potomac B 0.956 to 0.913; 3 NM Potomac B 0.922 to 0.888), and Potomac
    duplicates are higher (A 84 to 116, B 90 to 97). The cause is not found. This is the hole `REG-ON-CARD-REGRESSIONS`
    in the hazard log (`revisit: true`); it must be resolved before registration is turned on by default.
- **OA-TRK-419** The fusion network profile takes up to 68 work units of 8 radars (544 sources), keeps
  each radar's own sensor id, and keys sources past 255 apart from those below.
  - **Across units.** An aircraft whose plots move from one unit's radars to another's keeps one
    track. Two aircraft 3 km apart crossing a unit boundary together keep their own tracks.
  - **Losses.** Losing one radar, or a whole unit, while an aircraft crosses starts no second track
    for it.
  - **Evidence.** Shown on grids of 120 sites (15 units) and 543 sites (68 units), at 122 km spacing
    and 150 km range.
- **OA-TRK-420** When a radar's plots are associated, the network profile leaves out a track only when
  the track cannot reach any of them. A track is left out when its range from the radar, less the
  farthest it can travel since its last state (speed, climb allowance and association window), still
  exceeds the radar's farthest plot plus the 2,000 m registration limit. A track with no altitude or
  no last state is never left out. The tracks, alerts and counters are the same bits as with no
  prefilter.
- **OA-TRK-421** The network profile's per-source buffers are sized from the busiest real hour
  (13 Nov 2026 over the 543-site grid), at twice the measured peak rounded up to a power of two:
  512 plots per source per scan, 1,024 live aircraft per source and 256 gated pairs per source per
  bucket. Pending inputs are the exception: 16,384, because addressed reports wait for the whole
  second, and 8,192 refused 208 reports a second in a synthetic test of 10,500 aircraft and 64
  radars. Registration history keeps 10,080 samples, a full day plus a margin.
  An input over any of these caps is refused and counted per source, and the pending and pair peaks
  are published, so a busier hour shows before it overflows.
  The 512-plot cap per source stays the limit, but its room is not reserved for every source: the
  plots of one bucket, which all come from the 16,384 pending, lie in one pool of at most that many
  (the sources' count times 512 when that is less) with the places of each source in it, and the
  lists a source's association needs are held by the eight sources of a work unit in turn. A plot
  over a source's 512, or over the pool, is refused and counted per source as before. The
  reference slots of the registration estimator are reserved for a radar only when registration is
  on (one slot with it off, where nothing reads them), and the bucket's events are reserved for
  the pending reports and one event for each plot of the pool.
- **OA-TRK-433** When the fusion layer's addressed-report queue or plot queue is full, its losses
  are spread instead of falling on the same aircraft or radar every second.
  - **Rule.** While a queue has room nothing changes. Once it is full, each new input is one loss,
    taken by a cursor that steps once per loss around a circle of the queue's places plus as many
    places as were lost at the last drain, and carries over from second to second. A step on a
    queue place displaces the input waiting there and the new one takes its place. A step past the
    queue refuses the new input. Inputs are applied in arrival order whatever was displaced, so a
    displacement changes nothing but which inputs are lost.
  - **Fairness.** While under half of a second's inputs are lost, no queue place is lost in two
    seconds running and every place loses the same share. A radar whose plots arrive together can
    lose most of one second's plots, but not every second. Measured with 4 radars of 20 plots a
    second into 64 places, each radar lost exactly 20% over 180 s, against one radar losing 80%
    every second before.
  - **Emergencies.** An input whose Mode A code is 7500, 7600 or 7700 is never displaced while an
    ordinary one lies within 64 places of the cursor, and a new one takes such a place even where
    the cursor would refuse it. With only emergencies in reach it is refused and counted. Alert
    state is not visible at this layer and gives no protection.
  - **Counts.** Every loss is counted by queue and reason (displaced, refused, refused because only
    emergencies were in reach) and their total is the existing overflow count. Lost emergency
    inputs are counted apart. The same input gives the same losses on every machine.
- **OA-TRK-422** The track scorecard compares published track rows with true flight paths every 6 s
  and reports horizontal and vertical position error (p50, p95, p99, nearest rank), time to first
  track, drops, false tracks, identity swaps and duplicate tracks per aircraft.
  - **Claim.** A track alive at a scoring time (latest row at most 5 s old, advanced by its own
    velocity and vertical rate) claims the nearest true aircraft within 1,852 m horizontally and,
    when both carry an altitude, 500 ft vertically. Ties go to the lower aircraft id. The nearest
    claimant is the primary; the others are duplicates.
  - **Faults.** A drop is a gap of more than 3 scans between tracked times within one stretch of
    truth; a hole in the truth starts a new stretch. A false track is alive at a scoring time and
    never claims an aircraft. A swap is a change of claimed aircraft between runs of at least
    2 scoring times. Duplicates count once per aircraft, at their peak.
  - **Inputs.** The scorer reads only output rows and truth, never a plot's label or the
    tracker's own assignments. The gates and limits are placeholders until a sourced value
    replaces them.
- **OA-TRK-423** The scorecard runs three modes on the same truth and the same simulated plots:
  ADS-B only, with no plots; radar only, with every Mode S address stripped and no ADS-B, where
  every output key must be a radar handle; and fused, with the plots as simulated plus ADS-B. A run
  on a recorded hour prints aggregates only and refuses any row inside a sealed window.
- **OA-TRK-424** The scorecard prints an ESASSP block after its existing lines, each metric with its
  limit from EUROCONTROL-SPEC-0147 Ed 1.3 Vol 1 Tables 3 and 4 and a pass or fail. The scoring step
  (6 s) is the truth grid and the grid of R3. It reports position RMS per flight against 300 and
  500 m and the recommended 210 and 350 m (R4), passing only when every tracked flight meets the
  limit; probability of update per flight against 97% (R2), by the measurement-interval method of
  Ed 1.3 Vol 1 section 4.2.2.1.1 for two services, 5 NM at an interval of 6 s and 3 NM at 5 s (the
  limits of R1, section 4.2.1): the flight's trajectory is cut into portions of one interval
  centred on the flight's first report, a report on a boundary belonging to the portion that starts
  there; only portions entirely inside a run of scoring times covered by a radar whose scan period
  is at most the interval count (the coverage volume, section 4.1.3.1), the times outside being
  listed with the periods of the radars that do cover them; a portion is updated when any track
  claiming the flight published a non-tick row in it, each report counting once (a second track
  for the same aircraft is a supernumerary report, section 4.1.7.4, and adds nothing), and a
  coasted row is not an update (its validity is local, section 4.1.7.1) but the figure counting
  it is printed apart, marked for information; a flight of 100 or more portions has NR / NT and a
  shorter one has 1 - (NT - NR) / 100, at least 0 (Equations 1 and 2); the share of flights whose
  best case, every portion holding a radar plot counted updated, reaches 97% is printed; scoring
  times in the run's first `warmup_ns` are not scored for R2 and R3; the share of positions after a gap over
  3 periods against 0.5% (R3), a hole in the truth not counting as a gap; falsely confirmed tracks
  with at least 3 reports that never claim a truth flight, per hour, near a true track within 9 NM
  against 1 per hour and within 7 NM against 2 per hour (R20), with those away and those with fewer
  reports counted apart; incorrect identity against 0.1% (R15), comparing Mode A always and the
  address only for an aircraft-address key; and identity change delay against 15 s and 24 s (R13),
  a change never shown failing. Swaps and duplicate tracks are printed from the scorecard's own
  counts with a target of 0. No flight is excluded for being short, and R2's data-age condition is
  not applied; both are stated in the block's header.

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
  candidate, suppress its free plots or establish duplicate aircraft identity. The one exception is
  OA-TRK-443, which uses the broadcast address, not proximity or a code, to identify a radar track.
  This covers a candidate that reaches confirmation. Known limit, measured on synthetic traffic at
  20,000 ft (3 noise seeds each): when two close aircraft are each seen by only one radar and one has a
  track a scan or more before the other, the second aircraft's plots can pass the gate of the first
  one's track and be applied to it, so the second never gets a track of its own. With radars 34 and 45 NM
  away this hid the second aircraft in 2 of 6 runs at 0.5 NM; the other four had two tracks but missed
  2 to 13 scans each. At 1 NM and more nothing was hidden. With radars 226 to 242 NM away,
  beyond the horizon for that height, all 12 runs at 0.5 and 1 NM hid it, 3 of 6 at 1.5 NM, and none
  at 2 NM or more. When both confirmed in one second at that distance, 1 of 6 runs at 0.5 and 1 NM hid it.
  No counter or flag of its own says so. `close_pair_each_seen_by_one_radar_report` and
  `close_pair_geometry_report` show it.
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
  Local radar keys are not a lifetime count: after the last key before the absent-address marker the serial comes
  round to 1 and passes over any key a track still holds, and the marker is never issued. Only if the next 64 keys
  are all held is the candidate refused and counted.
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
- **OA-TRK-074** Radar registration uses a reference aircraft only after it has made five residuals
  (`REG_STABLE_SCANS`) whose spread, the plot against its ADS-B position, is within three times the
  residual's own standard deviation, so that a reference whose position drifts or jumps against the
  radar's plots never counts; at least four distinct such references must be current, and a reference is
  used only when its mean residual agrees with the median of the others'. A few references that misreport
  their position (two of twelve, 250 m) do not move the estimate, which stays within 10 m and 0.015
  degree of the truth, and two references alone teach nothing. Through the fusion layer, two of eight
  ADS-B aircraft displaced 200 m leave the estimate within 20 m.
  - **A majority that lies the same.** References displaced by one common amount have no spread and
    agree with each other, so the tests above cannot refuse them. A new radar-only track counts only if
    its first plot lies where the plots of a dissenting reference fall: a stable current reference whose
    mean residual is more than three standard deviations from the estimate, whose ADS-B track is, at that
    moment, as far from the plot as its own residual says, within four standard deviations of the
    residual's error. Those are plots of a reference aircraft that the radar and the ADS-B no longer agree
    about, left over without a track; an aircraft with no transponder is not counted. An update that
    would move the estimate by more than three of its own standard deviations while two such tracks
    have appeared on that radar within 120 s is not applied; a large move kept while none were about is
    taken back, to the estimate before it, if two appear after it within ten minutes. Either raises the
    suspect state of the radar, counted, and withholds every update; the estimate stays the last good
    one, and the published history repeats it. Suspect clears by itself when for ten minutes
    (`REG_SUSPECT_CLEAR_NS`) no such track has started and at least twenty residuals of agreeing
    references since (four references of five scans) hold together, their spread within three times the
    residual's own noise on both axes, as a stable reference's must; each such track restarts the ten
    minutes. The held alignment is then applied by the ordinary update, through the rate limit, which
    holds for an hour after each clear on any radar, whatever its time in use or deviation. Ten
    minutes is the hold above: a displaced reference is stable after five scans and its track forms
    after three more plots, about two minutes on a 12 s radar, so the ten minutes is five times the time
    a displaced reference needs to show, and the time for an aircraft entering coverage to do the same.
    It is a guess, and the scenario tests report the time. Once an axis has been in use for an hour with
    a deviation of 10 m (0.02 degree), it moves at most 2 m (0.002 degree) a minute from where it stood
    at the start of the minute, and each step cut back is counted. A late plot timed before the minute began is
    held by it too and begins no new one. Whether the hour is over is told by the radar's newest plot, so a late plot
    timed before it was over is held like the rest. The 2 m is a guess, eight times the
    model's one-sigma drift of 0.25 m a minute; no measured radar bias history exists here. A realigned
    radar is followed at that rate after the hour (as soon as the estimate has restarted and its deviation
    is above 10 m, at once), and not at all while the state is suspect. Outside that hour a radar in use for
    less than an hour has no rate limit, so a first move on a cold radar is kept until tracks start at a
    dissenting reference's plots and take it back; a lie that every reference tells and that leaves no
    such track for ten minutes is then walked to at 2 m a minute and stopped by the next one.
  - **Through the fusion layer.** Five of eight reference aircraft displaced 1 km outward leave the
    published bias at its prior (the 80 m bias is not learned; the radar-only track is as far off as
    with registration off, and no persistent ghost track appears where six do with it off); suspect
    clears after 600 s and the lie is then walked to at 2 m a minute, not jumped to (the published bias
    is more than 100 m off for 28 s, the first seconds before any track has started); a lie 0.8 degree sideways around the radar is
    held the same way by its offset in azimuth; at 2 km no residual is used; a lie growing 50 m a minute to 2 km leaves the bias at 48 m against 80 m,
    suspect raised and never cleared while it goes on. A real step of 300 m after ninety minutes is
    followed in 111 s with nothing suspect. Without the limits the 1 km lie pulled the bias to -893 m and
    displaced the radar-only track by 959 m.
  - **Hole.** A lie that a majority of references tell from the first report, one amount for all, is learned in full when
    it is up to about 400 m (the gate of the 75 m prior of OA-TRK-445), taken back after suspect at about 410 to 450 m, and refused
    from about 550 m; see `REG-FIRST-LIE-BAND` in the hazard log (`revisit: true`) and OA-TRK-445 for the revisit triggers.
  - **Shown.** A suspect radar is shown as `REG SUSPECT <radar> <count>` wherever the scope shows radar
    health (OA-DSP-073) (not yet in a production session, see FUSION-SESSION-HOLES).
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
- **OA-TRK-087** A report the tracker did not take (a repeat, or one refused for its covariance) does not
  count toward a track's eligibility as a registration reference. Neither does a report that is not direct ADS-B
  (multilateration, ADS-R, TIS-B or other, whatever accuracy it states), nor a direct report that fails its own quality
  fields (`M_LOW_QUALITY`): a track is eligible on three direct reports that pass them, counted since the last report of
  any other kind, and only while the latest report applied to it is one.
  - **Residual risk.** The reference is the track's position, in which a report of another kind keeps a small weight after
    three direct ones.
  - **Tests.** `a_report_that_is_not_direct_starts_the_count_of_direct_reports_again` and
    `only_direct_adsb_that_passes_its_quality_fields_can_be_a_registration_reference` (`fusion.rs`).
- **OA-TRK-088** A report is used when it arrives, at its own time, and no delay is added for it. An advance closes
  every bucket before its time, whether or not the bucket held an input. A report that arrives for a closed bucket and
  is timed no more than 10 s before the end of the newest processed bucket (and never more than the tracker's
  out-of-order window) is processed in the advance it arrives in: buckets in time order, a plot compared with each track
  at the plot's time, and applied through the tracker's out-of-order path. An older one is counted late and dropped.
  Where the track has taken something newer than the plot's bucket, the plot is compared with the track as it stood
  before that bucket, forecast to the plot's time, which is what the plot on time was compared with. Where the track's
  history does not reach that far, its newest state is moved back along its velocity and climb rate and its position
  uncertainty widened by a turn of 3 degrees a second over that time.
  - **What a closed bucket kept.** In a late bucket a track that has taken another plot of the radar of the same
    second, at another time and in an earlier advance, is left out of that plot's gates before the assignment. A radar
    sees an aircraft once a turn, so a plot that no other track takes is treated as two on time are: it may start a
    candidate. A plot that reaches a track which has the radar's plot of that scan (less than half a scan from it,
    before or after) is not applied, one plot of a radar for a track in a scan: it is deferred and starts no
    track. A plot of an older scan than one the track has is superseded, not lost. An exact copy of a plot already
    processed (the same radar, time, range, azimuth, address, altitude and Mode A code) is counted a duplicate and left
    out, also when the plot has been corrected since. A late plot of an older
    scan than a candidate of its radar holds, lying where that candidate then was, is superseded and starts no second
    candidate. Late plots of one scan count once toward a run of held plots. A candidate takes one hit a scan, as
    before. A report older than one already applied does not move back what the fusion keeps about the track.
  - **Repeats.** A plot of the same radar, time, range and azimuth as one before it that says something else of the
    aircraft is a repeat: the radar has added or corrected its address, altitude or Mode A code. It never updates a
    position. Of a plot of the same bucket it fills in what that plot says before the bucket is processed. Of a plot
    processed earlier it goes to the track that took that plot, in the advance it arrives in, whatever other tracks
    are near: the code and the altitude as the plot's own, with the vertical estimate run again from the plot on. The
    later word stands, by arrival, whether the plot and its repeat come in one advance or in two. A 24-bit address
    that no track has goes to a radar-born track when the repeats of two scans, at most 36 s apart and with no other
    address between, name it (OA-TRK-443); address 0 is none. A repeat that gives no code clears none.
    One that gives another code replaces the plot's, except that 7400, 7500, 7600 and 7700 are not put out by another
    code: the two then stand in conflict and the emergency is shown (OA-TRK-460). A newer code of the track stands. A
    repeat is counted (`plots_repeated`), neither applied nor lost. It is a plot of its own, on time or late, when no
    track took the first, when that track has ended, when it names another aircraft than the first plot or its track,
    or when both the altitude and the discrete code differ from the first plot's and no address the two share says
    they are one: two aircraft at one place. Where
    only the track can tell, because the first plot named no aircraft and the repeat does, the repeat waits until the
    bucket's plots have gone to their tracks. The repeat of a plot that a candidate took starts no second candidate.
    Two exact copies on time are two plots, as before.
  - **Limit of repeats.** The altitude is not given when the plot is no longer in the track's history of 12
    measurements, or is the oldest there and came with an altitude, or the track is in an unconfirmed move. A plot
    whose altitude is so far from its track's that no track takes it has no track for its repeat either. What the late
    repeat of a plot says that only a candidate has is not kept: an emergency code sent that way in an aircraft's first
    scans is shown with the first plot or repeat that brings it once the track exists, a scan later at 4.8 to 12 s a
    scan. The track
    that took a plot is known for the last 16,384 plots, 131,072 in the network profile (4 bytes each: 65,536 and
    524,288 bytes).
  - **Limit of solving a second in several passes.** A pass commits on the plots it has. Of two aircraft 0.1 NM or less
    apart, the first pass can give its one plot to the other's track. With a second return of one aircraft in separate
    advances, short-lived radar-only tracks can come and go more often than with both on time, but no more are live
    at once. Such a track can raise a conflict alert against its own aircraft, as one from two returns on time can.
  - **Limit of latency that varies.** A candidate expires when its radar's processed scans pass its window. Where the
    latency of one radar varies by more than a scan, an aircraft's next plot can still be on the way then, and the
    plot starts the candidate again. Fifty aircraft without ADS-B, one radar of 4.8 s, 180 s, 20 runs of each spread:
    up to 4.7 s of spread every aircraft is one candidate and one track; at 6 s 4 runs start 1 or 2 candidates too
    many, at 8 s 18 runs up to 9, at 10 s all 20 up to 18. None of the extra ones is confirmed, and no aircraft is
    left without a track. A radar of 12 s shows none up to 10 s.
  - **Work of one advance**: buckets processed again are taken oldest first until they have cost 12 million units of work
    (tracks visited, pairs tested, initiation and index work, 12 a report or forecast from history). The rest wait in
    the input queue and are taken in the next advance, oldest first, while still inside the 10 s; a wait that passes
    the 10 s is counted as late. They share the queue's room with new reports: a report that arrives
    at a full queue takes the place of the oldest one waiting there that is of an older bucket and carries no emergency
    code, and with none left the queue sheds by its own rule; either is counted. Buckets not processed before are never
    held back. A wait that lasts is shown to the controller, and so are the losses it leads to (OA-REG-098).
  - **Superseded.** A plot or report older than everything its track's history holds (because 12 newer measurements are
    in, or the track began or restarted later) is not applied, starts no track, and is counted superseded by source. It
    is not a loss. Measured with 2 to 24
    radars on one aircraft and 0.3 to 2.5 s of latency, none is superseded or lost, and the position error at each
    frame is worse than with the same plots on time, because the newest of them are not yet in: 81 to 83 m on time
    against up to 115 m with 2 radars, 61 against 92 with 4, 47 against 76 with 8, 34 against 62 with 16 and 29
    against 53 with 24. A deeper history would not change that and would cost 72 bytes a track for each entry.
  - **Arrival.** The result may depend on the advance a report arrives in. It does not depend on how the calls were
    batched for the same arrivals, and the same arrivals give the same bytes. It does not depend on the order, inside
    one advance, of the reports of closed buckets, which are ordered by all they say (time, position, squawk, velocity,
    flags), an emergency code first, so that of two such reports of one aircraft and time the emergency code is the
    one kept. Plots of closed buckets are ordered by time, radar and place; those of one place, a plot and its
    repeats, keep their order of arrival, since the later corrects the earlier. Reports of the bucket the advance closes keep their order of arrival where their times are equal, except that an
    emergency code goes before another report of the same aircraft and time (the first 64 emergency reports of an
    advance). Reports
    given in time order are processed as before, bit for bit.
  - **Passes.** One advance processes each bucket once: at most the ten closed buckets inside the 10 s, in time order,
    then the buckets it closes.
  - **Limits.** A track's history holds its last 12 measurements: of a track that takes more than 12 in 10 s, a plot
    older than all of them is paired by the newest state moved back and is then superseded. The one-plot-a-scan rule reads the plot-scan notes of a radar (2,048 a source in the network profile); a
    note refused for want of room is counted (`plot_scan_full`) and a late second plot of that track is not seen as
    one.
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
  Known limit, measured on synthetic traffic with 64 radars: a radar-only aircraft that has two
  tracks can have its plots held until one track starves. At 10,500 targets 25 were untracked at
  72 s and 5 at the end, and one starved track took another aircraft's plot and ended 14.5 km off.
  The tests that show it are kept and ignored, with no bound loosened.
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
  clock back (an accepted measurement ends the run of late refusals). A run of late refusals steps the
  clock back only if it comes from at least `min(2, n)` distinct sensors, `n` the live sensors (those
  that delivered within the drop age of the clock), so one sensor's back-dated burst never steps back a
  clock that two sensors keep. The sensors of the run that made the last confirmed step forward are not
  counted in `n` while the clock is within the drop age of that step (the gate keeps the step's time and
  those sensors; a step back clears them), so a clock they put ahead can still be stepped back by the
  real sensors (OA-TRK-200).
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

### ADS-B position against radar plots (oa-adsb-check)

This check is a library, and it never removes or changes a report. The regional session runs it with radar
fusion on (OA-REG-105 to OA-REG-107; the fusion's record of what it applied is OA-TRK-452).

- **OA-TRK-425** A reported position is carried to the time of one radar plot by its reported velocity, and the slant
  range and azimuth the plot's site would measure of it are predicted on WGS-84. The result gives each difference
  (the azimuth the shorter way round), the bound used and whether the plot is inside it. Each bound is the caller's
  gate times the root sum square of the radar sigma and the position sigma, plus the site's bias bound. The position
  sigma is the reported 95 % radius over 2.4477, and in azimuth it is taken over the ground range and is at most pi.
  Range and azimuth are judged separately.
- **OA-TRK-426** A value that is missing, not finite or outside its limit is refused with a named reason that has its
  own saturating count, and records nothing about the aircraft. A missing 95 % radius is refused and never read as
  zero. The checks run in one fixed order and the first failure is the reason given. A report and a plot further
  apart in time than the caller's limit (a shorter one without a velocity), or with no height from either, are
  refused. The numeric limits are our own choices, not FAA values.
- **OA-TRK-427** An aircraft is suspect when at least the caller's count of its newest results, in a window of at most
  16, are outside their bound. Only new results clear that verdict, never time: with no result for longer than the
  caller's limit a suspect is shown as a stale suspect, and any other aircraft as stale. A registered aircraft with
  no result is unchecked, not in agreement. The listing is in order of address and does not depend on the order in
  which aircraft were added.
  `CheckTable::compare` is the first half of `observe` (the residual of a pair, a refused pair counted as before,
  nothing recorded) and `CheckTable::record` the second (one result, outside or inside, for an address and a time; a
  full table refuses a new address as before). `observe` is `compare` then `record` of what the bound says. A
  caller that knows more than the pair may judge the result itself and record it or not; a result never recorded
  is not counted accepted and does not make the address known. The verdict rule over the recorded results is
  unchanged. The regional session uses the two so that one radar's own offset is not recorded as a displaced report
  (OA-REG-105).

- **OA-TRK-428** A full table makes room for a new aircraft by replacing the oldest stale entry that is not suspect,
  or if there is none the oldest stale suspect, which is counted. The lower address goes first in a tie. A suspect
  that is not stale is never replaced: with nothing else to replace, the new aircraft is refused and counted.
- **OA-TRK-452** A fusion with the record turned on (`fusion_enable_check_events`, off by default) copies what it
  applies into one table reserved at that time: each direct ADS-B report that reaches the tracker, taken or not (a
  multilateration, rebroadcast or other report is not an aircraft's own statement of where it is and is not recorded;
  `a_report_that_is_not_direct_adsb_is_not_recorded`), and each radar plot assigned to an address-keyed track
  (`HOW_HARD` or `HOW_ASSOC`, with `HOW_UNAPPLIED` added when the tracker did not take it, which includes an addressed
  plot the fusion's own gate refused as too far from the track), in the order and at the time the fusion applies them.
  A plot applied to a radar-only track is recorded as one that names no aircraft (`CheckEvent::Lone`). The caller
  empties the table after each advance; an event with no room is counted (`fusion_check_events_lost`). The record
  reads and changes no decision, counter or output row of the fusion, and its table is not part of
  `network_fusion_owned_bytes`. The fusion adds one pointer for it. The consumer is the regional session's ADS-B
  position check (OA-REG-105).
- **OA-TRK-429** `O_CODE_CONFLICT` (512) marks every row of a radar-only track on which two radars each have a
  run of at least 3 consecutive applied plots with one valid discrete Mode A code, the codes differ, and
  the runs overlap for at least the sum of the two radars' scan periods. It clears after 3 consecutive applied
  plots without such a pair, or when fewer than 2 radars have reported a coded plot within
  `RADAR_DISAGREE_SCANS` of their scans. It changes no position, gate or assignment.
  - **Counts.** `code_conflict_onsets` counts raises, and `code_conflict_table_full` counts tracks left
    unchecked, since at most 4,096 radar-only tracks are followed. `fusion_code_check` tells an unchecked track
    from a clear one.
  - **Limits.** Codes ending in 00, 1200, and absent, garbled or invalid codes never count, so the flag can't
    see two aircraft on the same code or with no code (OA-TRK-323). The flag is above the low byte, so the
    canonical row, the output digest and spill files don't hold it. The scopes draw it as the tag `2AC?`
    (OA-DSP-131) from the rows a fusion writes; a regional session's rows carry it only when it runs radar fusion
    (`--radar-fusion`).
- **OA-TRK-431** `O_RADARS_SPLIT` (1024) marks every row of a radar-only track on which two radars' own plots follow
  different paths. For each radar the last 8 applied plots are kept (time, east and north in a local frame, the
  plot's covariance), and each pair of radars is compared by one joint fit of both radars' plots (OA-TRK-476): the
  offset of one radar's path from the other's, less what the pair's calibration expects (OA-TRK-477, OA-TRK-478), is
  tested with a chi-square (2 degrees of freedom) on the fit's variance, each radar's floor (OA-TRK-479) and the
  calibration's uncertainty, and the flag is raised when it is above
  the pair's threshold (18.4, the 1e-4 quantile, or 13.8 when both radars are near: OA-TRK-486) on 3 applied plots in
  a row. It clears after 3 applied plots in a row that find every pair at or under half its threshold (OA-TRK-487), or when fewer than 2 radars have an applied plot in the last `RADAR_DISAGREE_SCANS` of their scans,
  though no plot arrives (looked at once per `fusion_advance` or `fusion_finish`, on the raised tracks only, never on
  the whole table). It reads no Mode 3/A code and changes no position, gate or assignment. The detector is on,
  flagging only, in every fusion made by `fusion_new` and `fusion_new_network`; `fusion_set_radar_split` turns it
  off, or adds freeing. Until 21 Dec 2026 each radar's plots were fitted alone and the two fits compared at the
  middle of their common span on a fixed bias of 50 m and 0.05 degrees; the evidence paragraphs below that are
  dated before then were measured with that test.
  - **Applied plots only.** A plot the tracker refused, rejected, held or dropped as late, or began a new track
    with, is not an applied plot and is not used in the fit or in the count of applied plots. The detector is told of
    an applied plot after the tracker has taken it.
  - **Rejected plots.** A plot that no track took, or that was held for ambiguity, is noted per radar in a second
    record of a radar-only track that has a record, apart from the applied plots. For a plot no track took the
    track is the nearest radar-only track (by slant range and cross-range at the start of the bucket) within 3 NM
    or 3 times the radar's 95% plot error at the plot's range (twice the larger of the range and cross-range
    standard deviations), whichever is larger; the plot is used only when the plot's own radar has no applied plot
    on that track (a radar that feeds a track gives no evidence of a second object on it). For a held plot the
    track is the one it was held against, and for a plot the association gave to a track and the tracker
    rejected as a jump (`jump_rejected`) the track it was given to, with the same rule as for a held plot. What is noted is the plot's offset from the track's predicted position
    at the plot's time, less what the calibration of the plot's radar with the radar feeding the track expects
    (OA-TRK-480), and the covariance of the offset (the plot's, the prediction's, the calibration's and twice the
    radar's registration bias at the plot). It counts toward a run of its radar when the offset is above 18.4 on that
    covariance (the plot lies apart from the prediction) and, after the first, the difference from the run's
    newest plot is not above 18.4 on the sum of their covariances (they agree); an apart plot that does not agree
    starts a run of one, a plot not above 18.4 ends the run, and so does an applied plot of the radar. A run
    silent for more than `RADAR_DISAGREE_SCANS` of its radar's scans starts again. The flag may rise on this
    evidence only when a run of one radar is 3 plots long and not silent for more than that, and a different
    radar has at least 4 applied plots on the track whose fit is good on both axes; it then rises or stays up on
    the same 3 applied plots in a row as for two radars' applied plots, and the radar of the run is the one that
    `free_plots` leaves free. It clears when the evidence or that radar's applied plots no longer hold and fewer
    than two radars have applied plots, or as before. Evidence that another track explains does not stand: when a
    radar-only track applies a plot of a radar it applied a plot of within the last `RADAR_DISAGREE_SCANS` scans of
    that radar (one new to the radar explains nothing), a run of that radar on another track (up to 4 tracks
    looked at for each applied plot; a plot with more holders counts `reject_explain_cap_hit`) that is not silent for more than that many scans, and whose newest plot the
    applied plot agrees with (its offset from that track's prediction, on the same covariance and the same 18.4,
    taken as one more plot of the run), is dropped, and a raised flag that no pair of applied fits and no run
    holds any longer is cleared there (`reject_explained_runs`, `reject_flag_cleared_explained`). A rejected plot never moves a track or the mark: the mark is
    set only after an applied plot, by the same call as before, and is cleared on restore, switch-off and
    coast as before. Late plots, plots refused by validation or conversion, plots deferred at a work or pair limit,
    Mode S plots that missed their address's track, plots seen before any track exists (`_no_track_yet`), plots with no track within the window, plots that a track
    gated and the assignment gave to another plot, and the plots past 16 searched in a radar's bucket are never
    evidence; nor are plots whose nearest track is not radar-only, has no record, is fed by the plot's own radar,
    or whose value cannot be judged. Each plot used and each plot ignored is counted by its reason
    (`fusion_split_stats`).
  - **The mark.** While a track's record is raised, the track's mark is restated after each applied plot that has a height
    of its own, so a restart of the track (which clears its marks) cannot leave a raised track unmarked past the next
    such plot. A plot with no height (OA-TRK-479) can clear the mark and does not restate it. It is
    cleared when the track coasts past the silence limit, when a fusion takes a restored tracker
    (`fusion_restore_tracker`: the checkpoint holds the mark, the detector's table is not in it and starts new, and
    the detector raises the mark again once its record has refilled) and whenever `fusion_set_radar_split` is
    called, off or on (the mark of `O_CODE_CONFLICT` is never touched). An onset is counted only when the tracker
    took the mark.
  - **Freeing.** With `free_plots` also set, the plots of the later radar of a flagged track (the radar that first
    had a plot applied to it later) are not offered to that track in association and stay free, so that radar's own
    candidate can form. No other gate or assignment changes. Freeing is off by default, and with it off every
    position, gate and assignment is that of the build without the detector; only the flag is added.
  - **Memory.** The detector's table (8,192 slots of 800 bytes, 6,553,600 bytes, `fusion_split_bytes`) and its list
    of raised keys (4,096 keys, 16,384 bytes) are counted in the fusion's footprint (`fusion_network_owned_bytes`)
    and in its buffer list. A full table is swept for
    records of tracks that are gone at most once per bucket; between sweeps a plot of a track with no record is
    refused at once. The rejected-plot evidence is a second table of 2,048 slots of 176 bytes
    (360,448 bytes, at most 1,024 tracks, two radars each), made when the first rejected plot is kept (two slots,
    352 bytes, with the detector until then, so a world of ADS-B reports alone never holds it), counted in
    `fusion_network_owned_bytes` and in the buffer list, and swept of the tracks that have no record once a bucket
    when full. Nothing is kept per plot: the nearest track of a plot is found when the association finishes and
    the offset is computed in its turn.
  - **Counts.** `fusion_split_stats` counts onsets, evicted radar slots, tracks left without a record (at most
    4,096 are followed), sweeps of the table and freed plots: each plot of a radar's bucket that lies inside the coarse window of a track whose
    plots of that radar are left free, counted once however many such tracks it lies in. Off, or with `free_plots` unset,
    that count stays 0. The rejected plots used (`reject_used_unassigned`, `reject_used_held`, `reject_used_unapplied`, of which
    `reject_ended_runs` lay within reach and ended a run) and ignored (`reject_ignored_late`, `_invalid`,
    `_capacity`, `_addressed`, `_no_track_yet`, `_no_track`, `_lost_assignment`, `_other_track`, `_no_record`, `_unusable`,
    `_out_of_order`, `_table_full`, `_feeding`, `_search_cap`) `reject_evidence_evicted` (a fifth radar's run taking the place of another's), `reject_explained_runs`, `reject_flag_cleared_explained` and `reject_explain_cap_hit`
    are counted while the detector is on.
  - **Limits.** What the flag can be relied on for depends on how far the radars are and on whether the pair's
    calibration is in use (8 common tracks, OA-TRK-477). Radars 59 and 89 km away, pair taught, synthetic aircraft
    (first seed set): 556 m apart, flagged in 200 of 200 runs; 926 m, in every run that hides an aircraft (39 of 39)
    and also in 49 of the 137 runs that hide none; 300 m, in 13 of 200; 100 and 200 m, never. Radars 411 and
    452 km away: under 1 NM never, at 1 NM in 16 of 200 runs, at 1.5 NM in every run that hides an aircraft (106 of
    106), and on the prior, before the pair is taught, in 1 of 200 at 1.5 NM. On the four recordings (OA-TRK-481) a
    taught pair of radars can tell 350 m across the course at the median at Sarasota and 790 to 840 m at Knoxville
    and in the Potomac files; 1 NM can be told on 98 % or more of the pair observations at every one of them, 926 m
    on 57 to 65 % and 500 m on 17 to 23 % at those three. Two aircraft planted on one code in the four recordings
    carry the flag, at 500 m, for 46 to 62 % of the time they are on one track (66 of 178 such pairs never do) and,
    at 926 m, for 17, 41, 85 and 80 % of the seconds in which no other track holds either; at 1 NM the tracker
    holds two tracks for 97.9 % of the time or more and the short joins left were not flagged. So, with the
    pair taught and on synthetic aircraft, the flag can be relied on from about 0.3 NM where both radars are
    within 90 km and from about 1.5 NM where they are over 400 km away; on the recordings it is a hint at every
    separation measured, and its absence says nothing.
    What it cannot tell is one radar's error on one aircraft from a second aircraft that only this radar resolves.
    As recorded (24 Dec 2026, this check alone) the flag is on 0, 21, 4 and 4 tracks in 65, 259, 45 and 45
    minutes, none of them two aircraft. Of Knoxville's 22 raises 7 are on rejected plots alone and 15 on a pair of radars; at those 15
    the farther radar, a median of 137 km away and seeing the aircraft at or under its horizontal, put it a median
    of 0.165 degree (350 m) to one side for a minute, to the same side at 12 of the 13 that could be checked, while
    the nearer radar's plots lay a median of 45 m from the aircraft's own ADS-B reports. Other aircraft through the same place do
    not show it, so nothing learnt from other aircraft takes it off. Counted on the recordings and not built for
    that reason: a table of each radar's error by azimuth and elevation, learnt from the ADS-B aircraft in time
    order, held a correction for both radars at 5 of the 15 raises and took half of the offset at none, and with
    each radar's floor lowered to what that table leaves the flag is, in a replay of the recorded observations, on
    30 such tracks at Knoxville for 21; the
    validity letters of code and height are lost 7 times as often with a second aircraft in the beam, on 2.75 %
    of its plots against 0.39 %, too seldom to raise or to hold a flag.
    What would change it is the radar's own account of each plot, which a STARS playback row does not carry and
    nothing here reads: ASTERIX category 048 item 130 (the run length of the plot, the number of replies, their
    amplitude, and the primary plot's range and azimuth less the secondary's), which `oa-asterix` decodes
    (OA-AST-009), and the aircraft address on a Mode S plot. Two aircraft in one beam make a longer run than one
    can, on every scan, and an azimuth taken from a short run is a candidate for the errors above. Neither is
    shown: no recording held has the item.
    The flag is above the low byte, so the canonical row, the output digest and spill files don't hold it. The
    reports in `crates/oa-track/tests/radar_split.rs` give the synthetic cells, with and without a calibration in
    use ("Since the calibration" below).
  - **Holes.** Row w1-10 stays open on the limit above (`revisit: true`, hazard-log entry
    FIELD-MON-RADAR-PLOT-ACCOUNT): when a radar feed that fills item 130 comes to hand, count the item on real
    pairs of aircraft and on the single tracks flagged, before any rule is built on it.
  - **Evidence (5 Dec 2026).** Measured with the detector told of every plot offered to the track, applied or
    not (before), and again with applied plots only (after), by the same `radar_split_report` on GitHub (2 seed
    sets of 200 runs per cell, 88 cells, flagging only; before run 47550207280, after run 47550216501). Lone
    aircraft (single, turn, turn 3, climb and crossing, radar bias x0, x1 and x2, 12,000 runs): the flag rose in 8
    runs before and in 8 after (0.07%). Two aircraft on one track (pairs 100 m to 1.5 NM and 2778 m apart, 5,600
    runs): the flag rose in 901 before (16.1%) and 709 after (12.7%). The loss is where the second aircraft's
    plots are refused by the tracker's gate and so no longer reach the detector: the pair 926 m apart seen by the
    near radars, 95 of 200 runs before and 1 after (first seed set), and the pair 2778 m apart seen by the far
    radars, 137 before and 123 after; the pair 556 m apart near is 200 of 200 in both. In the 300-target
    mixed world (240 s, 64 radars) no track-scan was over the threshold, before or after; with 20 planted pairs
    the scans over the threshold in flagging mode were 1,649 of 59,304 before and 1,449 after (runs 47550214060
    and 47550223529), and the pairs on one key stayed 13 of 20 with the detector off or flagging. The per-track
    tag-alert report (`tag_alerts_report`, 100 runs per cell) is the same before and after, with no tagged
    track in either. Before this change, at 10,500 targets and 64 radars over 180 s on 3 seeds no track was
    flagged, so no single aircraft was flagged in about 20,600 radar-only track-minutes, and in the 672-cell
    study (200 seeds each) a lone aircraft was flagged in 84 of 9,600 runs (0.9%) and the flag showed on 2,982 of
    the 33,538 runs where one track stood for two aircraft (8.9%); those two studies have not been run again. The
    rest are pairs whose plots lie inside the radars' noise and bias; it is a hint, not a detector of every
    merged pair.
  - **Evidence with rejected plots (5 Dec 2026).** The same reports on GitHub, with the evidence of rejected plots
    (new) against the build of the line above (old, `origin/main` c47e0cb), flagging only. `radar_split_report`
    (old run 47566682918, new 47574459309, same seeds): lone aircraft, 8 of 12,000 runs old and 8 new (0.07%); two
    aircraft on one track, 709 of 5,600 old (12.7%) and 812 new (14.5%). The worst cell, the pair 926 m apart seen
    by the near radars, was 1 of 200 old and 53 new in the first seed set, and 0 old and 49 new in the second (95
    of 200 with every plot offered, before applied plots only); the far radars' pair 2778 m apart 123 old and 125
    new, and 132 and 134 in the second set; every other cell is the same old and new (the near pair 556 m 200 and
    199 of 200, the far pair 1852 m 26 and 27). Rejected plots over the 88 cells and 2 seed sets: for the pair
    cells 1,886 plots no track took and 1,167 held plots used (1,160 of them within reach of the prediction,
    which ends a run and is no evidence), 657 ignored because the plot's own radar feeds the nearest track, 50 for
    want of a record and 28,010 plots seen before any track exists (5 a run, at 10, 22 and 34 s; counted since as `_no_track_yet`, 0 for `_no_track` in every cell); no plot ignored
    as late, refused, deferred, addressed, lost to another assignment, past the search limit or out of order.
    Mixed world, 300 targets, 64 radars, 240 s (old run 47568341570, new 47574469035): the statistic over its
    threshold on 0 of 18,360 track-scans old and new, and no track flagged, old or new. 20 planted pairs (old run
    47568350107, new 47574478805): 13 of 20 pairs on one key in both, 19 keys flagged on 1,854 output rows old and
    new, 1,449 of 59,304 track-scans over the threshold old and new (486 of 60,464 with freeing, old and new). The
    per-track tag-alert report (old run 47566704095, new 47574488742): the pair 0.2 NM apart, near radars, has a
    tagged track in 1 of 100 runs (0 old); every other row is the same, with no tagged track.
  - **True miss per cell (5 Dec 2026).** The pair reports count, per cell and mode, two measures. An aircraft is
    hidden at the end when the run has fewer live tracks than aircraft at its end. It is hidden transiently when 3
    or more of its plots in a row (from its fifth scan) were not applied by the tracker to a key that took at
    most 1 plot of the other aircraft in the 36 s up to it. For each, the reports give the runs hidden, those the
    flag never went up in, and the runs not hidden the flag went up in; and, for the runs with nothing hidden at
    the end, what the first flag sat on by the plots the tracker applied in the 36 s before it: one key holding
    at least 2 plots of each aircraft (merged), an aircraft with no key holding 2 of its plots (untracked), each
    aircraft held by a key of its own (own tracks), or neither clearly (unclear). Before the evidence of jump-rejected
    plots (run 47591274060) and after (run 47591297878, and 47591503385 for the last line), flagging only, seed set
    0 (set 1 in brackets). This is the engine of 5 Dec, not today's: "Since the calibration" below has the cells
    as they are now.

    | Cell | Hidden at the end | Never flagged, before | Never flagged, after | Hidden transiently | Never flagged, before | Never flagged, after | Flag in runs never hidden, before | Flag in runs never hidden, after |
    |---|---|---|---|---|---|---|---|---|
    | near 100 m, 200 m | 200 | 200 | 200 | 200 | 200 | 200 | none | none |
    | near 300 m | 200 | 199 [200] | 199 [200] | 200 | 199 [200] | 199 [200] | none | none |
    | near 556 m | 200 | 0 [1] | 0 [1] | 200 [199] | 0 | 0 | none [0 of 1] | none [0 of 1] |
    | near 926 m | 39 [33] | 36 [31] | 0 [1] | 63 [57] | 45 [38] | 0 [1] | 35 of 137 [30 of 143] | 81 of 137 [72 of 143] |
    | far 100 m to 926 m | 200 | 200 | 200 | 200 | 200 | 200 | none | none |
    | far 1852 m | 200 [198] | 174 [171] | 174 [171] | 200 [198] | 174 [171] | 174 [171] | none [0 of 2] | none [0 of 2] |
    | far 2778 m | 105 [112] | 1 [0] | 0 [0] | 130 [135] | 7 [3] | 5 [1] | 2 of 70 [0 of 65] | 16 of 70 [12 of 65] |

    Median time from hiding to the first flag at the end-hidden runs: near 926 m 193 s [235 s] over 3 [2] flagged
    before, 85 s [85 s] over 39 [32] after; near 556 m 86 s; far 1852 m 157.5 s [169 s]; far 2778 m 98 s. The
    flag sat, in the 161 [167] runs of near 926 m with nothing hidden at the end (50 [47] flagged before, 105
    [96] after), on own tracks in 50 [45], untracked in 0 [1], unclear in 0 [1] before and on merged 0, untracked 31 [24],
    own tracks 58 [58], unclear 16 [14] after; at far 2778 m (95 [88] runs, 21 [20] flagged before, 36 [34] after)
    on merged 17 [15], untracked 0 [1], own tracks 4 [3], unclear 0 [1] before and merged 17 [15], untracked 1 [1],
    own tracks 18 [17], unclear 0 [1] after. The flagged output rows at near 926 m went from 169 of 90,316 (1.9
    per 1000) [163 of 93,759] to 12,450 (137.9 per 1000) [10,372 (110.6 per 1000)]. For the own-tracks flags after
    (run 47591503385): in the 36 s before the flag the other aircraft had a mean of 2.6 [2.7] plots applied on
    another key and 0.3 [0.2] not applied on the flagged key.
  - **Cause of the near 926 m miss (runs 47589174481, 47591297878).** In the near 926 m runs with an aircraft
    hidden (seeds 9, 18 and 29 of set 0, among the 36 never flagged), one track holds the aircraft's plots of
    one radar, and the other radar's plots (the other aircraft's, 926 m away) are assigned to that track by the
    association and rejected as jumps by the tracker on each scan (offered 2, applied 1, `jump_rejected` 1 a
    scan). The detector was told of applied plots only, and of plots no track took or that were held; a plot
    the tracker rejected after assignment reached neither. The record of that track held the one radar's plots
    (no slot for the other radar, or one of 1 to 3 plots), so the pair statistic, 87 for these two radars on
    paper, was never computed, and the evidence held 1 to 3 plots. Giving the detector these plots as evidence
    (as a held plot is) cuts the hidden runs never flagged from 36 [31] to 0 [1] of 39 [33] and, counting
    transient hiding, from 45 [38] to 0 [1] of 63 [57].
  - **Cost.** The same change raises flags in runs the transient measure says were never hidden, from 35 [30]
    to 81 [72] of 137 [143] at near 926 m and from 2 [0] to 16 [12] of 70 [65] at far 2778 m, and the flagged
    rows at near 926 m about 70-fold. The own-tracks flags rise about 3 scans after a run of 3 rejected plots (3
    plots to make the run, 3 observations to raise), when the other aircraft already has its own track again. Lone
    aircraft are unchanged (8 of 12,000 runs, 0.07%, run 47589676394, old 47574459309), the 300-target mixed
    world still has no track flagged (run 47589686675), the planted pairs are unchanged (19 keys, 1,854 rows, run
    47589697299), and the tag-alert report is unchanged (run 47589707205).
  - **Evidence that another track explains (6 Dec 2026).** After the cost above, a run of rejected plots that
    another track's applied plot agrees with is dropped, and a flag only it held is cleared (the rule is in
    "Rejected plots"). The same `radar_split_report` (run 47594403506, flagging only, seed set 0 [set 1]), against
    the build before the rule (run 47591297878). Every other cell, both measures, has the same figures to the
    digit, and so do its flagged rows. This is the engine of 6 Dec, not today's ("Since the calibration" below):

    | Cell and measure | Before | After |
    |---|---|---|
    | near 926 m, hidden at the end, never flagged | 0 of 39 [1 of 33] | 0 of 39 [1 of 33] |
    | near 926 m, hidden transiently, never flagged | 0 of 63 [1 of 57] | 0 of 63 [1 of 57] |
    | near 926 m, flag in runs never hidden (transient) | 81 of 137 [72 of 143] | 49 of 137 [32 of 143] |
    | near 926 m, flag in runs with nothing hidden at the end | 105 of 161 [96 of 167] | 73 of 161 [56 of 167] |
    | near 926 m, first flag sat on (merged, untracked, own tracks, unclear) | 0, 31, 58, 16 [0, 24, 58, 14] | 0, 31, 27, 15 [0, 24, 18, 14] |
    | near 926 m, flagged output rows | 12,450 of 90,316 [10,372 of 93,759] | 10,623 [8,957] |
    | far 2778 m, hidden at the end, never flagged | 0 of 105 [0 of 112] | 0 of 105 [0 of 112] |
    | far 2778 m, hidden transiently, never flagged | 5 of 130 [1 of 135] | 5 of 130 [3 of 135] |
    | far 2778 m, flag in runs never hidden (transient) | 16 of 70 [12 of 65] | 3 of 70 [0 of 65] |
    | far 2778 m, first flag on own tracks | 18 [17] | 5 [3] |
    | far 2778 m, flagged output rows | 20,162 of 78,811 [21,086 of 77,534] | 20,017 [20,993] |

    The own-tracks flags at near 926 m fall from 58 [58] to 27 [18], by 53% [69%]. For those that remain, the
    other aircraft had a mean of 0.7 [0.7] plots not applied on the flagged key and 2.3 [2.3] applied on another
    key in the 36 s before the flag. The flagged rows at near 926 m are 117.6 [95.5] per 1000, against 1.9 [1.7]
    before jump-rejected plots counted, and 137.9 [110.6] before this rule: 15% [14%] fewer, still about 60-fold
    the build without the fix. The report does not split the rows between the runs that hid an aircraft, where the
    flag is right, and the others. The rule cleared 69 [53] flags and dropped 173 [185] runs at near 926 m, and
    cleared 3 [1] flags at far 2778 m. At far 2778 m one more run in the second seed set was hidden transiently
    and never flagged (3 against 1). Lone aircraft are unchanged (8 of 12,000 runs, 0.07%, run 47594403506
    against 47591297878), the 300-target mixed world has no track flagged (run 47594410447), the planted pairs flag
    the same 19 keys and 1,854 rows (run 47594417474), and in the tag-alert report (run 47594423986, against
    47589707205) one run of the near 0.2 NM two-aircraft cell no longer has a tagged track (1 of 100 before, 0
    after); its alerts are the same.
  - **What the flagged rows were (6 Dec 2026).** The pair reports class each flagged output row, in the run's own
    terms, at its second: an aircraft hidden (its last 3 plots, from its fifth, applied by no track); both
    aircraft on the flagged track (it holds at least 2 applied plots of each in the 36 s before); the other
    aircraft on a track of its own within 1 NM of the flagged track, with none hidden; or none of these. A stretch
    is a run of flagged rows of one class on one key not more than 14 s apart. Seed set 0 [set 1], flagging only
    (same code as run 47598957302; the figures are from the report run on the same commit):

    | Cell | Hidden | Both on the flagged track | Other on its own track within 1 NM | Neither |
    |---|---|---|---|---|
    | near 926 m, rows | 7,422 [6,326] (70% [71%]) | 143 [78] | 909 [688] (8.6% [7.7%]) | 2,149 [1,865] (20% [21%]) |
    | near 926 m, median stretch | 49 s [61 s] over 90 [73] | 11 s [12 s] over 15 [8] | 12 s [12 s] over 73 [54] | 24 s [24 s] over 89 [70] |
    | far 2778 m, rows | 227 [67] (1.1% [0.3%]) | 18,335 [19,490] (92% [93%]) | 0 [0] | 1,455 [1,436] (7.3% [6.8%]) |
    | far 2778 m, median stretch | 25 s [12 s] over 8 [5] | 108 s [109 s] over 153 [155] | none | 12 s [12 s] over 95 [98] |

    At near 926 m about 70% of the flagged rows are rows where an aircraft was hidden, which the flag is for, and
    9% are on a correct track with the other aircraft tracked beside it (a stretch of 12 s, one scan). The 20%
    with neither are rows where no aircraft met the hidden test (its last 3 plots all unapplied) and the other
    aircraft's track was not within 1 NM; the report does not say more of them. At far 2778 m nearly every flagged row is on a track
    that holds plots of both aircraft, which is the case the flag is for; the aircraft are 1.5 NM apart, so no row
    can have the other aircraft's track within 1 NM.
  - **The flags that remain on own tracks (6 Dec 2026).** In 5 of the 27 near 926 m runs (seeds 4, 12, 26, 50, 51
    of set 0) the other aircraft was a candidate, not yet a track. Its plots were jump-rejected on the flagged
    track or no track's, so they kept making a run of 3 on it; the candidate takes 4 hits to become a track (a
    plot a scan), and a track that does not exist cannot explain anything. Seed 4: run of 3 full at 118 s, flag
    up at 142.0 s, the other aircraft's track made at 142.1 s and the flag cleared at that plot. Seed 12: up at 106.0 s,
    track made at 130.1 s, cleared there (24 s). Seed 26: up at 106.0 s, track made at 118.1 s, cleared there (12
    s). Seed 50: the same, cleared at 118.1 s. Seed 51: up at 178.0 s, the track made at 214.1 s, cleared there
    (36 s; one of its plots, at 190.1 s, was again jump-rejected on the flagged track and kept the run fresh). So the rule
    works as built; the flag lasts from three scans after the run to the scan the other aircraft's track is
    made. Counting a candidate's agreeing hits as explaining the run would remove these, and is not done.
  - **Since the calibration (23 Dec 2026, measured 24 Dec).** The dated bullets above are the engine of 5 and 6
    Dec. The calibration (OA-TRK-476 to 480) changed the pair cells, and the report had a property it did not
    print: a run has one track or two and a calibration is used from 8 tracks (OA-TRK-477), so a run teaches no
    pair of radars and every cell of `radar_split_report` was judged on the prior. Flagging only, seed set 0 [set
    1]. "Before" is the parent of the calibration's commit (3421af8, run 51612723415); "prior" is that commit
    (42f8016, run 51612704862; `origin/main` c951ae1, run 51587285957, has 3 [2] fewer flagged runs at near 926 m
    and the same flagged runs elsewhere); "taught" is `origin/main`'s rule with the pair's calibration learned
    first from 24 lone aircraft that both radars see, of which 21 (near) and 22 (far) gave a sample (run
    51620585816, then a temporary change of the report):

    | Cell | Flag up, runs of 200, before | Prior | Taught | Hidden at the end and never flagged, before | Prior | Taught | Flag in runs never hidden, before | Prior | Taught |
    |---|---|---|---|---|---|---|---|---|---|
    | near 300 m | 1 [0] | 0 [0] | 13 [11] | 199 [200] of 200 | 200 [200] | 187 [189] | none | none | none |
    | near 556 m | 200 [199] | 187 [186] | 200 [199] | 0 [1] of 200 | 13 [14] | 0 [1] | none [0 of 1] | none [0 of 1] | none [0 of 1] |
    | near 926 m | 112 [88] | 18 [14] | 112 [89] | 0 of 39 [1 of 33] | 31 [27] | 0 [0] | 49 of 137 [32 of 143] | 8 [6] | 49 [32] |
    | far 1852 m | 26 [27] | 0 [0] | 16 [17] | 174 of 200 [171 of 198] | 200 [198] | 184 [181] | none [0 of 2] | none [0 of 2] | none [0 of 2] |
    | far 2778 m | 129 [135] | 1 [0] | 131 [139] | 0 of 106 [0 of 115] | 105 [115] | 0 [0] | 3 of 69 [0 of 62] | 0 [0] | 4 [4] |

    Every other pair cell is the same in all three: never flagged at 100 m and 200 m near and at 100 m to 926 m
    far, and two tracks with no flag at 1,852 m and 2,778 m near. Pair runs flagged, of 5,600: 917, 406 and 927.
    Lone aircraft, of 12,000 runs: 7, 22 and 22 (the lone cells are not taught). So on the prior the report's
    worst cell reads 31 [27] of 39 [33] hidden runs never flagged, and on a calibration in use it reads as on 6
    Dec, with the flag in 49 [32] of the 137 [143] runs where no aircraft was ever hidden.
    Near 926 m on the prior is one rule, OA-TRK-480's: a rejected plot of a pair with no calibration in use is
    judged on the whole registration prior. With the half prior of OA-TRK-477 in its place and nothing else
    changed (run 51615597388) the cell has 0 of 39 [0 of 33] hidden runs never flagged and the flag in 48 of 137
    [32 of 143] runs never hidden; with nothing added at all (run 51615542715), 0 [0] and 49 [32]. The far cells
    and near 556 m are the prior on two radars' applied plots (OA-TRK-477) and neither change moves their hidden
    runs by more than 5 [3] (far 2778 m with nothing added). In every engine measured the hidden runs found at
    near 926 m and the flags on its runs never hidden rise and fall together: they are the same rejected plots.
    Since 24 Dec a rejected plot of an untaught pair is judged on the half prior (OA-TRK-480) and the report
    flies each pair cell taught as well. On that build (run 51626865077) near 926 m untaught has the flag up in
    111 [89] of 200 runs, 0 of 39 [0 of 33] hidden runs never flagged and the flag in 48 of 137 [32 of 143] runs
    never hidden; taught, 112 [89], 0 [0] and 49 [32]. Every other untaught pair cell is as in the "prior"
    column and every taught one as in the "taught" column; pair runs flagged, of 5,600: 574 untaught and 927
    taught; lone aircraft 22 of 12,000. `an_aircraft_hidden_926_m_from_a_track_is_flagged` holds the cell on the
    first seed set, untaught and taught: it fails when more than a quarter of the runs that end with an aircraft
    hidden are never flagged, or when fewer than 10 runs hide one.
  - **The cap.** `reject_explain_cap_hit` counts each applied plot that found more than 4 other tracks holding
    a fresh run of its radar. It is 0 in every cell of `radar_split_report` (2 seed sets of 200 runs each), in the
    300-target mixed world (run 47598185132) and in the planted pairs (local run of the same commit, 3 modes).
  - **Limit of detection by geometry.** The detector compares the fit of one radar's plots with the fit of
    another's, at the middle of their common span, on the sum of the two fits' covariances and the two radars'
    registration allowance (50 m and 0.05 degrees a radar). The expected statistic of two aircraft a distance
    `s` apart is `s` squared over that covariance along the separation, and the flag needs more than 18.4. For
    the harness (one radar for each aircraft, plot error 70 m and 0.08 degrees, the aircraft 40 km north of the
    radars' line, separated to the north, at one altitude) the expected statistic with 8 plots a radar (the
    fit window), 24 plots (every plot of a run) and an unlimited number is:

    | Pair, separation | Radars' ranges | 8 plots | 24 plots | Unlimited | Plots needed with no allowance | Largest seen in 200 runs |
    |---|---|---:|---:|---:|---:|---:|
    | near (8,9), 100 m | 89 and 59 km | 1.0 | 1.2 | 1.3 | 34 | 6.0 |
    | near, 200 m | 89 and 59 km | 4.1 | 4.8 | 5.3 | 9 | 11.6 |
    | near, 300 m | 89 and 59 km | 9.2 | 10.9 | 11.9 | 4 | 19.3 (one run) |
    | near, 556 m | 89 and 59 km | 31.5 | 37.2 | 41.0 | 2 | |
    | far (7,8), 926 m | 411 and 452 km | 4.8 | 5.6 | 6.1 | 7 | |
    | far, 1852 m | 411 and 452 km | 19.0 | 21.4 | 22.7 | 4 | |
    | far, 2778 m | 411 and 452 km | 42.5 | 47.8 | 50 | | |

    Under the allowance the detector therefore cannot tell two aircraft from one when they are closer than
    about 425 m across the beam of the near radars (a statistic of 18.4 at 8 plots; 372 m with every plot of a
    run) or about 1,820 m across the beam of the far radars (1,600 m with every plot of a run), however many
    scans pass, because the allowance alone (528 m across the beam at the far pair) is larger than the
    statistic's signal. The statistics the reports show agree: 100, 200 and 300 m are hidden in every run and
    flagged in 0, 0 and 1 of 200, with the largest statistic of any track 6.0, 11.6 and 19.3; 926 m far is
    flagged in 0 of 200. With the allowance scaled to 0.58 the 300 m pair would reach 18.4 at 8 plots; no scale
    does for 100 and 200 m (they need 34 and 9 plots with no allowance).
  - **Relation to formation flight.** JO 7110.65BB para 2-1-13 says to control formation flights as a single
    aircraft, and the Pilot/Controller Glossary entry FORMATION FLIGHT, subparagraph a, defines a standard
    formation as one in which each wingman stays within 1 mile laterally or longitudinally and within 100 feet
    vertically of the flight leader (PCG F-5; para 5-5-8a adds 1 mile to the radar minimum for a standard
    formation, and para 2-1-13c has only the lead squawk a code). Other aircraft are separated by
    para 5-5-4 (3 or 5 miles in terminal modes, 5 miles in ERAM below FL 600) and para 4-5-1 vertically, so two
    aircraft that are not in formation and are closer than 1 mile at one altitude are already inside the radar
    minima. The separations the detector cannot tell apart (under about 425 m across the beam for radars at 59
    to 89 km, under about 1,820 m for radars at 411 to 452 km) are inside or at the formation dimension (1 mile
    is 1,852 m): pairs of that kind at one altitude are, for control, one aircraft when they fly in standard
    formation and a loss of separation when they do not. The requirement does not ask the detector to tell them
    apart; it says the flag may not rise for them, and the tag of a track that holds such a pair is the
    controller's to set.
- **OA-TRK-430** A tracker output table made with `output_new_with_meas` carries one more column, `meas_ns`, with one
  entry per row: the time of the newest measurement the tracker applied to the track when it wrote the row, taken
  from the track's own last-update time. A measurement the tracker refused (position gate, plausibility, a failed
  numerical step) is never in it, and a row of a track that has applied none holds 0 (unknown). A table made with
  `output_new` has no such column: nothing is reserved, filled or checkpointed for it, and no other column, digest,
  track log or checkpoint changes. The column is cleared with the rows, rolled back with them and copied by the
  checkpoint, and it is not part of the output digest.
  - **Use.** The stand-alone replay asks for it, so its rows age from the last applied report (OA-DSP-099). No
    regional session asks for it yet; it gives its own times.
- **OA-TRK-437** A radar plot is refused as the report of a track when the distance from the track's last update implies a speed above `max_speed_mps` (OA-TRK-416) after the plot's own position uncertainty is allowed for.
  - **Bound.** The plot is refused when its distance from the track's position at its last update exceeds `max_speed_mps` times the time between them (before or after the update), plus three standard deviations of the plot's position (the larger of its two axes). A refusal is counted (`pairs_refused_speed`); the plot may start or join another track.
  - **Limit.** An aircraft that really flies above `max_speed_mps` (1,000 kt by default) is refused by this rule and cannot be followed by a radar track; the bound is the system's, set in OA-TRK-416. The rule is applied once to each gated pair, a bounded amount of work per pair.
  - **Registration offset.** At a small time since the last update the reach is little more than three standard deviations of the plot. Two radars whose uncorrected registration offset is larger than that refuse each other's plots of one aircraft, until registration removes the offset; the refusal is counted and the plot may start a track.
- **OA-TRK-438** A radar plot never re-anchors a track. Once `RESYNC_AFTER` radar plots have been refused as jumps the track is latched: it takes no more radar plots until an ADS-B report is applied. A latched radar-keyed track ends as dropped at once, and the plots that were offered to it start a new candidate. A latched address-keyed track stays, because ADS-B can still carry it, and association skips it for radar plots. ADS-B resynchronisation is unchanged. `RESYNC_AFTER` is 5.
  - **Bound.** Radar plots (`M_RADAR_PLOT`) are refused by `reject_jump` without resynchronising and by `apply` while the run of refusals is `RESYNC_AFTER` or more; the run ends only on an applied update. Each pair refused for the latch is counted (`pairs_refused_latched`).
  - **Outage.** An aircraft followed by a latched radar-keyed track has no track for about 8 scans of its radar: the five plots refused as jumps, and then the initiation of the track that replaces it.
- **OA-TRK-439** During a coast the coarse association window stops growing once the track's deviation reaches the speed bound times one scan over eight, and after three scans without a plot a radar plot is taken only inside a gate of three standard deviations of the larger of `hypot(500 m, 15 m/s times the time since the last plot)` and the track's own deviation, or with the track's own discrete code. A matching code allows the plot and is never proof of identity (OA-TRK-323).
  - **Bound.** The window is at most 3 km plus the speed bound over one scan, 9.2 km at 12 s; a track reported with a wider covariance keeps it. The gate is 1.5 km at no time, 2.2 km at 36 s, 2.6 km at 48 s and 3.1 km at 60 s; 15 m/s is the velocity error of a radar track of a few plots (about the square root of two times 150 m over 12 s). The code allowance applies only to a plot already inside the coarse window and the exact gate; codes ending in 00 (0000, 1200, 7000 among them) match nothing. A refusal is counted (`pairs_refused_coast`).
  - **Limit.** An aircraft that begins a turn while its track coasts three scans or more can be farther from the gate than the gate is wide (a standard-rate turn at 250 m/s for 24 s is about 3.8 km off the straight extrapolation, against a gate of 1.8 km) and then loses its track to a new one unless its discrete code is on the track. Widening the gate by that turn was measured on the four recordings and was not kept: wandering keys rose from 0 to 1 and 3, and the longer strong swaps of the Potomac files rose from 44 and 47 to 66 and 63 even when the term was limited to 24 s.
  - **Origin of the figures.** The 15 s of OA-TRK-440, the three scans, 500 m, 15 m/s and 1 km are ours: they were set on the same four recordings the card is run on (two Potomac files, Knoxville, Sarasota), not on others.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry NOHOP-THRESHOLDS-UNVALIDATED): validate these figures on recordings that were not used to set them.
- **OA-TRK-440** An address-keyed track that has had ADS-B at some time and has none for 15 s or more is output with `O_IDENTITY_UNCONFIRMED` until an ADS-B report is applied. When it is so silent, a different discrete Mode A held for two plots in a row whose miss exceeds the larger of 1 km and three times the track's deviation ends the track, and a new radar-keyed track carries on; the code is not written to the address track.
  - **Bound.** The run is consecutive: a plot with no code, a code that is not discrete, the track's own code, or a miss inside the threshold ends it, as does an ADS-B report; ending the track leaves the count at zero. Each refused plot is counted (`pairs_refused_code`).
- OA-TRK-441 and OA-TRK-442 are retired and were not built: the rules they set (a moved track held to its old path, and the end of a track on a second move) are done by the rules above, and no card run is cited for them.
- **OA-TRK-444** The scorecard's ESASSP block also prints the data-item metrics of EUROCONTROL-SPEC-0147 Ed 1.3 Vol 1,
  one line each with its limit of docs/BENCHMARKS.md 3.1 and a pass or fail: correlated errors (R5, section 4.2.5),
  relative time of applicability (R6, 4.2.6), probability of update with a correct pressure altitude (R7) and with a
  correct identity (R14, 4.2.2.1.2), incorrect pressure altitude (R10, 4.2.8), pressure altitude error (R11, 4.2.9),
  rate of climb error (R16, 4.2.13), speed error (R17) and track angle error (R18, 4.2.14). A metric with nothing to
  compare says "not measured".
  - **Reference.** The truth is a sample per scoring time. At a row's time inside a run of samples the reference
    altitude is the linear interpolation between the two samples around it; velocity and rate of climb are the
    difference of those two samples over the step; the transversal acceleration is the change of that velocity from the
    step before (at a run's first step, to the step after) taken across the velocity. A row with no sample after it
    in its run is not scored.
  - **Cost of R6.** The block also prints the number of aircraft pairs whose distance was computed, those within
    a latitude band of 0.17 degrees of each other.
  - **Reports.** The non-tick rows of the primary track, each once. R5 uses the tracked scoring samples.
  - **R5.** The error vector (track minus truth) is split along and across the truth velocity. A direction (ahead,
    backward, right, left) holds when its component exceeds 555 m (3 NM service) or 926 m (5 NM); a series is at
    least 3 consecutive samples of one run holding the same direction; the share is the samples in a series over the
    tracked samples, at most 0.03%.
  - **R6.** At each scoring time, of two tracked aircraft whose truth positions are within 11,110 m (3 NM service,
    interval 5 s) or 18,520 m (5 NM, 6 s), the latest report of each in the period; when they are less than half the
    interval apart the unsigned time difference is a sample. The RMS is at most 0.3 s.
  - **R10 and R11.** An altitude is incorrect when it differs from the reference by more than 200 ft (the 1,000 ft
    VSM tolerance), at most 0.1%. R11 is the share within 200 ft for stable flights (reference rate at most
    300 ft/min, 99.9%) and within 300 ft for climbing or descending ones (200 to 8,000 ft/min, 98.5%); a report in
    both ranges counts in both.
  - **R7 and R14.** The portions of section 4.2.2.1.1 are counted with NR the portions holding a report and NC those
    holding a report whose altitude is within 200 ft of the reference (R7) or whose Mode A code equals the truth's
    (R14); per flight Eq. 4 and 5 with NR for the denominator, globally the sum of NC over the sum of NR. R7 is at
    least 96% globally; R14 above 98% per flight. Without a truth code the identity item is not assessed. The
    transition period after a change is not excluded.
  - **R16, R17, R18.** RMS of the difference of the row's rate (ft/min), speed (m/s) and track angle (degrees, wrapped
    to 180, not scored below 1 m/s) from the reference, for stable and climbing flight (R16) and for straight flight
    and turns (R17, R18; a turn is a reference transversal acceleration over 1.5 m/s^2). Limits 250 and 500 ft/min,
    4 and 8 m/s, 10 and 25 degrees.
  - **Not computed.** R1 (a chosen parameter, not a measurement), R8 and R9 (data age, which a row does not carry), R12
    (a row has no emergency or SPI indication), R19 (the period over which false reports are counted is not stated
    in section 4.2.15) and R21 (verified by design, section 4.2.17).

- **OA-TRK-453** A track's speed and heading are published as known only when it has them. A track has a
  velocity once one of its reports since it began (or began again after a resync) carried a velocity, or once it has
  four or more position reports that span at least ten seconds. The same holds after a reacquire: when a report comes after a
  gap longer than the track's coast rule, the reports before the gap no longer count, so the track's speed is not
  provided again until a report since the gap carries a velocity or four of them span ten seconds (the filter is
  unchanged: one tight position after a gap can still set a speed the track did not have, as ADD7D2 did, 275 kt at a
  standard deviation of 7 kt for a 110 kt aircraft, and the row now says that speed is not measured). Before then its rows carry `O_VELOCITY_UNKNOWN`, and every
  consumer that records or shows a speed shows it as not provided: the presentation frame's track record carries
  `NOT_PROVIDED_I32` (`i32::MIN`) for both velocity components, and the recorded tracks file of a replay writes
  `i32::MIN`; the grader of OA-REG-097 compares no speed or track angle for such a row. Only a velocity the filter used
  counts: one its velocity gate dropped makes nothing known. A track held on the ground (OA-TRK-454) has no velocity of
  any report, so its rows carry the flag too. The filter's own velocity, its
  covariance and the output digest are untouched (the flag is above the low byte), so conflict alert and every
  other net still read the filter's state.
  - **Ours (four reports, ten seconds).** Chosen on the recorded 24 November hour: of 1,708,829 tick rows with the
    aircraft's own ground speed within 5 s, four reports and ten seconds hold back 672 rows (0.04 %), 217 of which
    were 60 kt or more wrong (32 %, the best share of the pairs tried: three reports 28 %, six 27 %, eight reports
    and twenty seconds 28 %). With the reacquire rule the same hour holds back 8,124 rows (0.48 %), 418 of them 60 kt or more wrong
    (5 %), and the rows 60 kt or more wrong that remain published fall from 336 to 135. A report with a velocity sets it at once: an unknown start is only for position-only
    feeds, where the first reports leave the speed at the filter's prior.
  - **Tests.** `oa-track` `velocity_publication.rs` (a birth, a gap with a large miss, a gap with a velocity report) and `hold_velocity.rs` (a dropped velocity); `oa-fresh-day` `grade.rs`.
- **OA-TRK-454** A confirmed track whose address reports on the ground is held where the report finds it:
  `tracker_hold_on_ground` predicts its filter to the report's time and leaves it still (velocity zero to one m/s, no
  turn), so its rows do not go on at the speed it had in the air. It changes nothing else of the track (its updates,
  ring and drop clock), so with no further report it is dropped by the normal rule. The session calls it for each
  accepted ground report (OA-DSP-088). The ground report carries no position, so the position held is the forecast
  one; a position and speed from the ground report itself would need the report to carry them (not done). The held
  track's speed is therefore published as not provided (OA-TRK-453), not as the zero it is held at: an aircraft on its
  landing or take-off roll reports on the ground at 50 to 100 kt.
  - **With the radar fusion** the track is held in each frame's advance while its address is on the ground
    (`fusion_advance_with_ground`): after the reports and plots of the frame are applied and before the rows are made, so
    a plot, or a late report that has the track filtered again, corrects its place and does not set it going. A
    position later than the ground report ends the hold.
  - **The report that ends a hold.** The first report after the ground report that is not a radar plot is set against a
    fresh velocity: with `dt` the time since the last ground report, the position is spread, an axis and one standard
    deviation, by max(25 m/s x dt, min(150 m/s x dt, 400 m)), 150 m/s being a new track's velocity spread, and the
    velocity is a new track's at the report's own time, so the report's velocity is taken as it is. One case differs: a
    reported velocity so far from the held zero that the filter asks for more process noise for it (over about 450 m/s
    within 3 s) is set against the held state, and is then refused or dropped. The ring of past reports starts again at
    any later report applied to a held track, a radar plot among them, so the speed is known only from reports used
    since. The hold's zero is the tracker's choice and refuses nothing. Limits: under 2.7 s the spread is 150 m/s x dt
    and not 400 m, so an aircraft that rolled far while its ground reports went on has its first report or two refused,
    its speed still not provided; so does one that went farther than the spread allows after they stopped. A real
    lift-off reported 926 m or more from the held place is taken as a move and marked unconfirmed for one report
    (OA-TRK-347). A radar plot applied between the last ground report and the first airborne one ends the held state
    without the fresh velocity, so the next report's velocity is judged against the little the plot says (its speed not
    provided until a velocity is used, or four plots span ten seconds); with the radar fusion the next frame's advance
    holds the track again while the ground report stands. For that one report the position gate is wider than for a
    track in flight.
    - **Ground and airborne reports in turn.** Each airborne report after a ground report ends a hold, so an aircraft
      that alternates gets the wide gate and no smoothing at each airborne report, for as long as it goes on: the track
      takes the report's place and velocity as they are, a place some hundreds of metres wrong included, and its speed
      is shown after an airborne report and not provided after a ground one.
    - **Why the spread.** A ground report carries no position, so the held position is as old as the hold's beginning
      while `dt` counts from its latest ground report: the 400 m stand for the roll made meanwhile when `dt` is 2.7 s or
      more, and 25 m/s x dt for the time after once that is the larger. On 227 recorded hold ends (17 December 2026, two
      centers) the gate takes what a new track's spread took under 3 s and what 25 m/s took from there. A forged
      airborne report after a forged ground report moves a 100 m/s track by up to 0.7, 1.5, 2.0, 2.2 and 5.5 km at 1,
      2, 5, 10 and 20 s, against none, 0.1, 0.4, 1.6 and 6.1 km with no ground report. What bounds the harm: a move over
      926 m is marked unconfirmed (OA-TRK-347), and a forged ground report alone already leaves the held track behind by
      the aircraft's whole flight.
    A tracker set to one straight filter (a
    comparison setting) cannot tell a held track from one that has not moved, and has neither rule.
  - **A move left open.** A hold ends the track's unconfirmed move (OA-TRK-348) only once the move's window is over at
    the hold's time, when the next report would have left it undecided too: a held track takes no report, and the old
    path, going on at its old speed, would widen the row without limit. The move counts as undecided. Inside the window
    the move, its mark and its rollback stay, so one wrong ground report does not take away the way back from a forged
    position. A genuine report near enough to the held place to pass the wider gate puts the track back on the old path
    by itself, and the report after it then decides the move. The mark that follows a move's resynchronisation keeps its own time. If the ground reports stop inside the
    window and nothing follows, the move stays marked and its radius grows with the old path until the track is dropped,
    as it does with no ground report.
  - **Tests.** `oa-track` `hold_velocity.rs`, `ground_hold.rs`; `oa-regional-session` `surveillance.rs`
    (`a_ground_report_holds_the_airborne_track_of_its_address_still`) and `ground_tests.rs`.
- **OA-TRK-493** The velocity published of a track is that of a forecast no further past the filter's newest update than a
  report of the track is due: `max(1.5 s, the track's expected update interval)` (`COAST_TURN_HOLD_NS`; its own interval,
  which the radar fusion sets from the scan periods, else the configured one, 1 s on live ADS-B). Past that no report says
  that a turn goes on, so it is not carried into what is shown: the heading stays where it then was, and the speed the two
  models' mean velocity had then. It is the velocity of the presentation frame and of the recorded tracks of a whole-NAS
  run. The track's row, which conflict alert and the other nets read, keeps the forecast of its own time, as do the aural
  events (OA-CA-083), the position and its covariances; nothing the filter stores changes. Where the two can differ by
  less than 0.1 m/s (`HELD_VELOCITY_LEAST_MPS`) the row's is published: that is decided from the stored state by an upper
  bound on the difference, so it is never published for a difference of 0.1 m/s or more.
  - **Why.** The turning model keeps its turn rate with no reports: an aircraft that rolled out unseen was shown turning
    on, and two headings drawing apart averaged to a speed it never had. On the 17 December 2026 hour at ZDC and ZLA,
    ADS-B reports set against the next one: after a turn, 10 to 20 s without a report, a velocity held from 1.5 s agreed
    with the next report in 92 and 90 % of seconds, the forecast carried on in 84 and 82 %; straight, they agree alike.
    The alerts keep the carried forecast because, given the held one, conflict alert at ZLA lost an alert that was right.
  - **Limits.** What is shown of a coasting track and what the alerts use then differ, and so do its shown velocity and
    the way its shown position moves. A turn that does go on unseen is shown behind by what it turned since. Radar-only
    tracks and the position forecast were not measured.
  - **Tests.** `oa-track` `coast_turn.rs`; `oa-regional-session` `presentation_tests.rs`
    (`a_coasting_turn_is_published_as_held_while_the_row_the_alerts_read_turns_on`).
- **OA-TRK-455** A controller's track entry, or an auto-acquisition area file, never stops an aircraft's reports from
  being tracked, drawn or read by the nets that cover aircraft with no flight (row w4-34;
  `docs/design/TRACK_CONTROL.md`). Track control changes the association of a flight with a target, the
  presentation and the controller's tracking, and nothing of surveillance: no report is refused or held off, the
  tracker and the radar fusion see every report, and in a radar fusion run every entry works. With no entry and no area
  file the table is one test and every pinned digest is what it was.
  - **Drop** (JO 7110.65 5-14-4) ends the controller's tracking: the flight's association with the target ends, and the
    aircraft is an unassociated target, still tracked, drawn and read by the nets exactly as any unassociated aircraft
    is (the intruder alert reads it as an aircraft with no controlled track; conflict alert follows the existing join
    rules). There is no hold on the reports and no "track lost" notice: the console says `TRACK DROPPED BY POSITION n`.
    The automatic address and code joins are held off for that aircraft, not its reports, until the controller starts
    it again or the flight's address or code changes. **Start** (5-14-4 c, 5-3-4) associates the selected flight with the
    target again and lifts a drop, a suspension or a free; it is refused when another position owns the flight or the
    target already carries another flight by the address join. **Start at** a position tags the first untagged target
    that reports within 2 NM of it (up to 8 points, each for 60 s).
  - **Tag** (5-14-4 c, 5-3-4 a) is the same association for a target no join reaches, a radar-only or Mode A-only
    aircraft with no address and no unique code that the controller has identified: `TRACK TAG callsign key` (the key
    in hex, an aircraft address or a radar handle) associates the named flight with that target whatever the joins
    say, and `TRACK TAG callsign AT lat,lon` does so for the first target within 2 NM of the point (up to 8 points,
    each for 60 s). It is refused, each with a numbered message, when another position owns the flight, when the target
    already carries another flight, when the flight is already associated with a live track elsewhere (the message
    names that track's key; the flight is never moved silently), when the flight is not active or departed, when no
    live flight or two have the callsign, when no live track has the key, and when the table of 128 tags or the 8 points
    are full. The tag holds until a drop, a free, the end of the track or the end of the flight's activity. While it
    holds an automatic join that names another flight for the target is refused and counted, and the controller's tag
    is not overwritten; a join that names the same flight agrees with it and the tag is kept. Conflict alert's plan
    predicate follows the tag exactly as it follows a join, so a tagged radar-only track is eligible for conflict alert
    as a track with a plan is.
  - **Safety nets.** A dropped aircraft is selectable, so a start can name it. Each entry is audited before it applies.
  - **Tests.** `oa-regional-session` `track_control_tests.rs`
    (`with_no_entry_and_no_area_no_aircraft_is_unassociated_and_nothing_is_asked`,
    `a_drop_makes_the_aircraft_unassociated_and_holds_until_a_start_or_the_plan_changes`,
    `start_lifts_a_drop_a_suspension_and_a_free_and_is_refused_when_nothing_holds_the_aircraft`,
    `a_tag_is_refused_for_each_reason_it_cannot_hold_and_is_otherwise_taken`,
    `a_tag_holds_until_a_drop_a_free_the_track_or_the_flight_ends_and_beats_the_area_gate`,
    `a_tag_point_tags_the_first_target_near_it_once_and_expires`);
    `input_log_radar_tests.rs` (`a_tag_gives_a_radar_only_track_its_flight_and_the_conflict_alert_reads_the_plan_after_it`);
    `track_control_nets.rs` (`a_dropped_aircraft_is_still_tracked_and_drawn_and_the_intruder_alert_reads_it`);
    `operator_track_control.rs`.
- **OA-TRK-456** An entry that names an aircraft is refused, with a numbered message and an audit record of the refusal,
  when another position owns the flight, when its owner is in doubt, when the aircraft has no flight in the flight
  table, when the track is in a state that forbids the entry (no live track; already dropped, suspended or free; nothing
  to start; a target that carries another flight), and when the table of 128 entries is full. A flight whose owner is
  not stated may be entered for by any position. The ownership, the track state and the table are read inside the
  entry, so a replay reaches the same answer. A radar fusion run refuses none of them.
  - **Tests.** `track_control_tests.rs` (`every_entry_that_names_an_aircraft_is_refused_when_another_position_owns_it`,
    `an_owner_in_doubt_and_a_missing_flight_are_refused_before_the_state_of_the_track`,
    `an_entry_on_an_aircraft_with_no_track_is_refused_and_a_radar_fusion_run_changes_nothing`,
    `the_table_of_marks_refuses_a_new_aircraft_when_full_and_an_aircraft_already_in_it`);
    `operator_track_control.rs` (`another_positions_aircraft_is_refused_and_the_owner_is_taken_and_audited`).
- **OA-TRK-457** Suspend and coast. **Suspend** (JO 7110.65 5-14-8, used only when data block overlap in holding
  patterns or near the final approach makes the picture unworkable) is presentation only: the frame carries a per-track
  flag (`DOUBT_BLOCK_SUSPENDED`) and the display draws the symbol, the velocity vector, the alert tags and the doubt tags
  without the rest of the block. Tracking, association and every net are unchanged, shown by identical open-alert
  digests, intruder pairs, tracks and flights with and without a suspend; a start lifts it. The order the order gives
  (tracks without an automatic altitude readout first) is controller procedure, stated and not enforced.
  **Coast** (5-13-8) is a flight-plan-aided track for a flight not in surveillance: `TRACK COAST callsign lat,lon age
  speed` names the flight by callsign, the point and age of the departure message or progress report it follows (b),
  and the speed, which the engine does not keep from the plan; its position is carried along the flight's resolved
  route (w2-51 route store) from the point nearest the report, at that speed. It is refused when the flight has a live
  track (the order's coast is for a flight not in surveillance), when no live flight has the callsign or two do, when
  the flight is not active, and, naming the reason, when it has no route in the store, the route did not resolve, a
  refused amendment blocks it, it has fewer than two points, or the report is more than 25 NM off it. It ends, handed
  to surveillance, as soon as the aircraft has a track (c), counted. It is drawn as a coast mark `CST callsign` with its
  basis (`OVERLAY_COAST_TRACK`). Its position is an estimate: it is not given to conflict alert or to the terrain
  warning as surveillance, which is a stated limit of ours.
  - **Tests.** `track_control_tests.rs` (`a_suspend_is_a_mark_of_the_block_and_nothing_else_and_ends_with_the_track`,
    `a_coast_entry_is_refused_for_each_reason_it_cannot_follow_a_route`,
    `a_coast_track_follows_its_route_at_its_speed_and_ends_when_the_aircraft_is_tracked`);
    `track_control_nets.rs` (`a_suspend_and_an_area_around_the_aircraft_leave_every_net_as_it_was`);
    `operator_track_control.rs` (`a_coast_entry_for_a_tracked_flight_or_an_unknown_callsign_is_refused`).
- **OA-TRK-458** A free (JO 7110.65 5-13-8 a, a track kept without flight plan data, as a reminder that the aircraft is
  under control) shows the aircraft's track without its flight on the scope, and the minimum conflict claim rule treats it
  as untracked. The flight stays what the session reads, so no alert is removed and the aircraft stays selectable; a
  start associates a flight with it again and lifts the free. A free ends with the track.
  - **Tests.** `track_control_tests.rs` (`a_free_marks_the_track_free_of_its_flight_and_start_restores_it`).
- **OA-TRK-459** Auto-acquisition (JO 7110.65 5-3-4 a: the automatic tagging of a target with its flight plan by
  beacon code) with an adapted file (`--acquisition-file`, at most 16 areas of 3 to 16 vertices, 4096 bytes) decides only
  the automatic flight association, never whether a target is tracked or shown. Inside an area that is on, the address
  and code joins tag a target; outside every area the target is tracked and shown unassociated until the controller
  starts it (or a start point takes it). A tag stays for the life of the track. A malformed file stops the start with
  the line and the reason. A controller turns an area on or off by name; the last area on cannot be turned off. A radar
  fusion run takes the file. The file's digest is logged and a replay under another file is refused.
  - **Tests.** `track_control_tests.rs` (`an_area_file_is_read_and_a_malformed_one_is_refused_whole_by_its_line`,
    `an_aircraft_outside_every_area_is_untagged_and_an_aircraft_inside_one_is_tagged_once`,
    `an_area_turned_off_tags_nothing_and_the_last_area_on_cannot_be_turned_off`,
    `a_start_point_tags_the_first_aircraft_near_it_once_and_expires`); `track_control_nets.rs`
    (`a_target_outside_every_area_is_tracked_and_shown_without_a_flight`); `operator_track_control.rs`
    (`an_area_file_gates_acquisition_and_is_part_of_the_replay`).
- **OA-TRK-460** A track states an emergency when its held Mode 3/A code is 7700, 7600, 7500 or 7400, or its ADS-B
  emergency status says so, and the two are combined by one written rule (row w2-69,
  `docs/design/AURAL_ALERTS.md`, JO 7110.65BB 5-2-3 to 5-2-6, 10-2-6). `oa_track_core::emergency` is pure: the
  emergency is a function of the held code and its conflict level (a same-time conflict keeps the emergency code among the
  conflicting ones, so a conflict never hides it) and of the status, with no clock, no allocation and no state of its
  own. Either source raises the emergency; where both state one and differ the higher stands (hijack, general, radio
  failure, lost link: the order of the tracker's conflict levels, with 7400 lowest because its lost-link procedure is
  programmed into the aircraft), so one source never lowers what the other states; every source that states one is
  named. The tracker keeps 7400 in a same-time conflict as it keeps the others: its conflict level is 5, after the
  2 to 4 that rows already written record for 7600, 7700 and 7500, and the level that stands is the one of highest
  precedence (`ident_conflict_rank`: 7500, 7700, 7600, 7400, ordinary), so no recorded level or digest moves.
  The ADS-B status reaches the session as its own input event (OA-ADSB-179); the session keeps the newest message of
  each address, for `ADSB_EMERGENCY_HOLD_NS` (30 s: a transponder repeats it about every 0.8 s while set and sends
  none when cleared, so one no message renews lapses), at most one for each track the session can hold. ADS-B statuses map as the codes of the same meaning: general and downed aircraft to 7700, no communications
  to 7600, unlawful interference to 7500; lifeguard, minimum fuel and the reserved value state none (no Mode 3/A code
  stands for them and no public source says ERAM or STARS flag them). A held code stays in force while old: a report
  with no code is no evidence it changed, and only a newer code replaces it. The limit is one state for each confirmed
  track, so the session's scratch of them is reserved at the tracker's capacity and never grows. MSAW is unaffected:
  `oa_msaw::MsawTrack` has no code field, so an aircraft squawking or leaving an emergency code cannot be dropped from
  it (5-2-3c).
  - **Tests.** `emergency::tests` in `crates/oa-track-core/src/emergency.rs` (the codes, the conflict levels, the
    precedence, the status mapping and the combination over every pair);
    `the_emergency_a_track_states_follows_its_held_code`,
    `the_adsb_status_of_an_address_states_its_emergency_until_the_hold_lapses` and
    `a_status_that_names_no_address_or_comes_from_no_surveillance_source_is_refused_and_the_table_is_bounded`
    (`surveillance.rs`); `an_adsb_emergency_status_event_makes_the_alert_and_lapses_when_it_is_not_renewed`
    (`runtime/transaction_tests/alert_control_tests.rs`); the conflict levels in
    `a_same_time_conflict_keeps_the_highest_emergency_level_and_a_later_code_clears_it` (`tracker.rs`).
- **OA-TRK-461** Every source says what became of each input before it is a `Measurement`: admitted, or refused with
  one reason from the source's own named list, counted per sensor so that received equals admitted plus the sum of the
  refusals, for each sensor and for the source (`SourceCounts`, `docs/core-api/SOURCE_CONTRACT.md`). A source keeps its
  own counters under their own names and offers `contract_counts` beside them. The reason that applies is the first rule
  the input fails, in the order of the list. An input that names no sensor in the source's table is counted under
  `NO_SENSOR`, and the records of a refused block are taken back from the per-sensor counts as from the totals.
  - **Tests.** `counts_balance_per_sensor_and_a_reason_past_the_last_is_still_counted` (`source_contract.rs`);
    `the_records_of_a_refused_block_are_taken_back_from_the_per_sensor_counts` and
    `a_record_of_a_source_not_in_the_table_is_counted_under_no_sensor` (`source_contract_cat048.rs`);
    `a_row_naming_no_site_is_counted_under_no_sensor_and_the_totals_balance` (`radar_input_tests.rs`);
    `a_plot_line_of_a_sensor_the_header_does_not_name_is_counted_under_no_sensor` (`oa-ppb` `source_contract.rs`).
- **OA-TRK-462** One function, `conform` (`oa_track_core::source_contract`), checks a source against the contract, and
  each source's tests call it: every exact input admitted with its time of applicability and sensor; every refusal
  reason reached, refused with that reason and counted under it; the counts equal the verdicts, per sensor, over random
  and real inputs; each bound admitted at its edge and refused one past it; a feed script that goes Unseen, Up, Degraded
  or Lost, and Up (skipped only for a source with no feed state of its own). A source broken in one way fails it.
  - **Tests.** `a_source_that_keeps_the_contract_passes_every_check`,
    `a_source_that_forgets_to_count_a_refusal_is_caught`,
    `a_wrong_time_of_applicability_a_missing_reason_and_a_flat_feed_script_are_caught` and
    `a_source_with_no_feed_state_gives_no_script_and_every_other_check_still_runs` (`source_contract.rs`); the
    conformance and broken-source tests of `source_contract_adsb.rs`, `source_contract_cat048.rs`,
    `radar_input_tests.rs` and `oa-ppb` `source_contract.rs`.
- **OA-TRK-463** No two sources share a sensor id, since the tracker's pools, budgets and duplicate check are per
  sensor (OA-TRK-450). Radar sites keep the ids 0 to 4095 of their table; ADS-B reports have the id of their kind of
  source: direct 4096, ADS-R 4097, TIS-B 4098, multilateration 4099, other 4100 (`ReportKind::sensor`). The id 65535
  (`NO_SENSOR`) names an input of no sensor in a count and is never given to the tracker. The session no longer gives
  every ADS-B report sensor 1, which a radar site 1 also had.
  - **Tests.** `the_adsb_kinds_have_their_own_sensors_clear_of_every_radar_site` (`source_contract.rs`);
    `each_kind_of_adsb_source_has_its_own_counts_and_feed_state` (`surveillance.rs`); the `KIND` row and log-byte tests of
    `oa-regional-input` and `oa-regional-session` (`input_log_codec_tests.rs`).
- **OA-TRK-464** A feed state is `Unseen`, `Up`, `Degraded` or `Lost` by a written rule per source (`FeedRule`,
  `FeedTracker`): lost when nothing has been admitted for longer than the loss time; degraded when the last judged window
  refused more than its share, or inputs arrive and none has been admitted; windows of fewer than the minimum are not
  judged. Windows are judged when the next input arrives, never by a clock. The figures are ours (no standard states
  them): ADS-B kinds lose at 60 s and degrade past 50 % of a 60 s window of at least 10 reports; the radar input's rule
  is the one of OA-REG-067.
  - **Tests.** `a_feed_with_inputs_and_none_admitted_is_degraded_then_lost` and the feed-script tests of
    `source_contract.rs`; the feed script of `source_contract_adsb.rs`; `the_session_radar_input_keeps_the_contract_with_its_feed_states`.
- **OA-TRK-465** Each source has one rule that sets the time of applicability `toa_ns` of what it admits and a window
  outside which it refuses the input as `outside_window`: the ADS-B adapter takes the report's own time; the CAT048
  decoder the record's time of day on the day nearest the caller's clock, inclusive of the window; the radar input 10 s
  either side of the row's receipt; the playback reader the line's own time inside the run's window. A bound is exact: the
  edge is admitted and one count past it refused.
  - **Tests.** the `bounds` of the conformance tests of the CAT048 decoder (the last and first counts of a day, 100
    counts either side of the clock), the radar input (10 s either side, to the second) and the playback reader.
- **OA-TRK-466** The share of the session's events that surveillance is guaranteed is divided per sensor, as the
  tracker's pools are: one sensor that floods loses only its own events, and every other sensor and source gets its
  place (OA-TRK-451). A reason of loss is counted per sensor (`session_sensor_refused`).
  - **Tests.** `one_sensor_flooding_leaves_every_other_sensor_its_share` and
    `a_source_over_its_share_cannot_take_what_the_others_have_not_used` (`oa-regional-input` `session.rs`).
- **OA-TRK-469** An anonymous plot of a primary return only (CAT048 I048/020 type single PSR, or a playback report of the
  radar-only type) carries `M_PRIMARY_ONLY` on its measurement, counted per sensor (`primary_only`, of the plots), and
  is tracked as every anonymous plot is: no association decision reads the flag, so a track with it and one without
  are the same. The measurement stays 72 bytes. A limit: a primary plot joins a track that exists, at the track's
  height, but with no height it begins none, so an aircraft seen only by primary returns gets no track.
  - **Tests.** `a_primary_only_aircraft_with_no_height_gets_no_track`, `a_primary_only_plot_reaches_the_tracker_flagged_and_any_other_plot_does_not` and
    `a_primary_only_aircraft_is_tracked_anonymously_exactly_as_any_anonymous_aircraft_is` (`fusion/primary_only_tests.rs`);
    `primary_only_records_are_counted_and_tracked_anonymously_as_any_other_anonymous_plot`,
    `a_single_primary_detection_is_counted_as_primary_only_and_every_other_type_is_not` (`source_contract_cat048.rs`);
    `primary_only_plots_are_counted_per_sensor_and_stay_inside_the_plot_count` (`radar_input_tests.rs`);
    `a_radar_only_report_is_a_primary_return_and_the_others_are_not` (`oa-ppb`).
- **OA-TRK-470** The multilateration source (`oa_track::wam`) turns a CAT020 report into a `Measurement` of the sensor
  `ReportKind::Wam` (4101) when it states a position (I020/041; a report with only a Cartesian position is refused),
  a time of day inside the caller's window and an aircraft address (a report with none, as a Mode A-only target, is
  refused and counted). The altitude is the flight level of I020/090 when it is valid and not garbled (25 ft steps), else
  the geometric height of I020/105 (6.25 ft, flagged `M_ALT_GEOMETRIC`), else none; the Mode 3/A code is kept when its
  validated and garbled bits are clear; no velocity is taken; the measurement carries `M_LOW_QUALITY`, as every report
  that is not direct ADS-B does. A report of a field monitor or a test target (RAB, TST) is a reference, not an
  aircraft, and is refused; so is a simulated target (I020/020 SIM) and a ghost (I020/170 GHO), each under its own
  name. The I020/030 codes for a multipath reply (1), a phantom SSR plot (10) and a duplicated or illegal address
  (16) are counted per system over every report of it (`WamFeeds::warnings`) and refuse nothing. The reports of a
  system whose last stated NOGO is 2 are refused; those of a system lost by silence are admitted, and its feed state
  says it is lost. Items the measurement does not read are counted, never refused. The simulator's own stream marks
  every report simulated, so the source refuses it as it stands; the tests offer it without the mark.
  - **Tests.** `the_wam_source_keeps_the_contract_on_exact_refused_bound_random_and_feed_inputs`,
    `a_report_becomes_a_measurement_of_the_wam_sensor_with_the_fields_its_items_state`,
    `the_items_a_measurement_does_not_read_are_skipped_by_their_length_and_counted` and
    `the_simulated_wam_stream_over_the_real_traffic_balances_per_sensor_and_conforms`,
    `simulated_and_ghost_targets_are_refused_and_warnings_are_counted_per_system` and
    `negative_levels_and_heights_and_the_time_of_day_are_read_from_their_octets` (`source_contract_wam.rs`).
- **OA-TRK-471** Every CAT020 and CAT019 record is admitted or refused with one reason from the source's list. A report
  is refused for the first it fails of `unknown_source`, `reference_target`, `simulated_target`, `ghost_target`,
  `system_nogo`, `missing_position`, `missing_time`, `missing_address` (no I020/220, or address 0), `out_of_range`,
  `outside_window` and `after_receipt` (a time of applicability later than the receipt, which the radar input refuses
  too); a status message for the first of `unknown_source`, `missing_time`, `out_of_range`, `outside_window`,
  `after_receipt` (applied, it would make every true status until its time a stale one), `bad_status` (a message type outside 1 to 3, or the undefined NOGO value) and `stale_status` (a time older than the
  newest message applied for its system, which then changes nothing). The count is kept per sensor and balances
  (OA-TRK-461); a record of a system not in the table is counted under `NO_SENSOR`; the records of a refused block are
  taken back from the counts and from the feed state as from the totals. A refused CAT019 or CAT020 block whose length
  is sound loses only itself and the blocks after it are read; when its first record names a system of the table the
  block is counted as one record of it, `malformed_block`, against its counts and its feed. Any other refused block
  ends the pass. A block of another category is counted and not read.
  - **Tests.** the conformance test of OA-TRK-470; `a_record_of_a_system_not_in_the_table_is_counted_under_no_sensor`,
    `the_records_of_a_refused_block_are_taken_back_from_the_counts_and_the_feed`,
    `a_bad_block_of_sound_length_loses_only_itself`,
    `an_old_status_is_ignored_and_a_nogo_system_gives_no_reports` and
    `a_source_that_forgets_a_refusal_or_the_silence_of_a_system_fails_the_contract` (`source_contract_wam.rs`).
- **OA-TRK-472** A multilateration report never claims a better position than its system: each axis variance of the
  measurement is the larger of the report's stated standard deviation (I020/500) and the system's own sigma
  (1 m to 50 km, stated in the system table), squared. A time of day past a day, a flight level or geometric height
  outside -2,000 ft to 100,000 ft, and a window edge are exact: the edge is admitted and one count past it refused. The
  table holds at most 64 systems, refuses a duplicate source, a sigma out of its range and a status period of zero.
  - **Tests.** `a_report_never_claims_better_than_its_system_and_a_height_stands_in_for_a_lost_level` and
    `the_system_table_refuses_what_it_cannot_hold` (`source_contract_wam.rs`); the `bounds` of the conformance test.
- **OA-TRK-473** Multilateration is its own kind of source, the sixth, with its own sensor id 4101, counts and share:
  the share of the session total that surveillance is guaranteed (OA-TRK-466), a hundredth, is divided among six
  sensors (it was five), the remainder one each to the first of them, so the source keeps the whole hundredth, the five
  sensors there were keep at least one wherever they had one (totals from 500), and one sensor that floods still loses
  only its own events. The kind is named `wam` in a
  text row (`KIND`) and is in the bits of the accuracy byte of the input log (index 5).
  - **Tests.** `the_adsb_kinds_have_their_own_sensors_clear_of_every_radar_site` (`source_contract.rs`),
    `one_sensor_flooding_leaves_every_other_sensor_its_share` and
    `a_source_over_its_share_cannot_take_what_the_others_have_not_used` and
    `the_sensors_share_the_whole_hundredth_and_none_loses_its_place_at_a_small_cap` (`oa-regional-input` `session.rs`),
    `a_kind_group_names_a_source_other_than_direct_and_direct_is_never_written` (`input.rs`) and
    `the_source_kind_is_the_bits_above_the_low_quality_bit_and_direct_is_the_old_byte` (`input_log_codec_tests.rs`).
- **OA-TRK-474** Each multilateration system has a feed state from its CAT019 status messages (`WamFeeds`): unseen before
  its first message or report; lost when no status message has come for more than three status periods, or its
  NOGO says the system is not operational (2); degraded when NOGO says degraded (1), or overload, time source invalid
  or a failed test target is set, or more than half of the last 10 s window of at least 10 reports was refused (field
  monitor and test target reports, normal traffic, are not judged), or
  reports have come and no status message has; up otherwise. The sensor is lost when every system is, degraded
  when any is lost or degraded, and up otherwise. The loss time (three periods) and the window figures are ours: the
  specification states none.
  - **Tests.** the feed script of the conformance test of OA-TRK-470;
    `a_system_with_reports_and_no_status_cannot_vouch_for_itself_and_two_systems_combine`,
    `reference_targets_do_not_count_toward_the_refused_share` and
    `an_old_status_is_ignored_and_a_nogo_system_gives_no_reports` (`source_contract_wam.rs`).
- **OA-TRK-475** A session with no other source tracks its aircraft from multilateration alone: the simulator's CAT020
  and CAT019 bytes for a system, the simulated mark cleared, are read by `WamInput`, which gives each admitted report as a position event of the
  multilateration kind (the flight level as altitude when there is one, no velocity, the larger axis sigma as its
  accuracy), and the session ends with one confirmed track for each aircraft, every report counted under sensor 4101.
  `WamInput` is not wired: no recorded or live input of a run reads CAT020 or CAT019, and only tests call it.
  - **Tests.** `a_session_with_only_wam_tracks_its_aircraft` (`wam_input_tests.rs` of `oa-regional-session`).
- **OA-TRK-476** Two radars' plots on one radar-only track are compared by one joint fit, not by two fits of their
  own (row w1-10). The plots taken are those of both radars from the longer of the two scan periods before the later
  of their two oldest held plots, so a radar that scans every 4.6 s is not set against two minutes of a radar that
  scans every 12 s. Each axis (east, north) is fitted by weighted least squares with one path over time, a straight
  line, or a quadratic when the line's chi-square is above the 1e-4 quantile for its degrees of freedom (the table
  runs to 13), and one constant offset of the first radar's plots from that path. The pair has evidence when each
  radar has 3 plots or more in the window and 2 or more inside the span both cover, and the fit of each axis is
  good; a pair whose quadratic is also bad has none. What the fit gives is the offset (east, north), its variance
  on each axis and the path's velocity at the middle of the window.
  - **Source.** None: no public FAA, EUROCONTROL or ICAO document gives a test for two aircraft on one radar track.
    The measurements are ours, on the four NTSB STARS recordings (OA-TRK-481).
  - **Our own choice.** The joint fit, the window, the 3 and 2 plots and the 1e-4 quantile. Two separate fits
    compared at the middle of the common span needed 4 plots of each radar inside it, which a terminal radar and a
    long-range radar almost never have: on the Sarasota recording that rule tested such a pair on 47 to 75 windows
    and the joint fit on 3,500 to 4,171.
  - **Residual risk.** A pair whose plots fit neither a line nor a quadratic (a turn sharper than 8 plots can
    follow, or a track that wanders between two aircraft) gives no evidence and raises nothing.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `the_joint_fit_gives_the_offset_its_variance_and_the_slope_exactly`,
    `the_inverse_refuses_a_pivot_that_is_not_above_zero`,
    `a_pair_needs_three_plots_of_each_radar_in_the_window_and_two_in_the_common_span`,
    `the_pair_statistic_carries_each_covariance_term_exactly`,
    `the_limits_are_the_1e_4_quantiles_for_one_to_thirteen_degrees_of_freedom` and
    `a_turn_seen_by_both_radars_is_one_curve_and_raises_nothing` (`core/radar_split.rs`).
- **OA-TRK-477** Each pair of radars has a calibration that says what the two radars' plots of one aircraft differ
  by, and a pair is judged on what is left once that is taken off. The calibration is five numbers: each radar's
  range bias (m) and azimuth bias (degrees), and the difference of the two radars' time stamps (s). A range bias
  moves a plot along its beam, an azimuth bias across it by the range times the angle, and a time difference along
  the aircraft's course by its speed; the offset the calibration expects of a track is those five through the
  beams of the two radars' newest plots (range to 16 m, azimuth to 1/65,536 of the circle) and the fitted velocity.
  The statistic is the chi-square (2 degrees of freedom) of the fitted offset less the expected one, on the sum of
  the fit's variance, each radar's floor (OA-TRK-479) and the covariance the calibration's own uncertainty gives
  the expected offset. A calibration is in use once 8 tracks have given it a sample. Until then, and for a pair
  that has none, the pair is judged on the prior: nothing expected, and the prior's covariance (37.5 m and 0.06
  degrees for each radar, 1.5 s between them), which hides more than a learned calibration does and is said so
  (`fusion_split_stats`: `cal.pairs`, `cal.pairs_in_use`).
  - **Source.** The range and azimuth priors are half the registration prior's (OA-TRK-445). The time difference is
    measured: on the four recordings a long-range radar's plots are stamped 0.9 to 1.5 s later than a terminal
    radar's for the same aircraft, which at 200 m/s is 180 to 300 m along the course, and the range and azimuth
    differences between radars reach 150 m and 0.22 degrees, three to four times the 50 m and 0.05 degrees the test
    allowed before.
  - **Our own choice.** The five parameters, the 1.5 s, the 8 tracks, the judging of an uncalibrated pair on
    the prior instead of not at all, and the half. A pair's offset carries each radar's floor (OA-TRK-479) as well
    as the prior, and with half the registration prior the largest difference of two radars on the recordings
    sits at 2 sigma of the pair, where with the whole of it (as this rule was first built) it sits at 1.2. Measured on
    every pair observation of the four recordings as recorded (2.1 million), each judged as if its pair had no
    calibration: the whole prior and the half both flag no track; 0.45 of it flags 1 and 0.3 of it 11; no range
    or azimuth prior (the 1.5 s kept) flags 100, and none of the three, the fixed allowance of before with the
    joint fit, 401. With 500 m put between the two radars'
    paths across the course, the share of those observations over the threshold is 8 %, 1 %, 2 % and 3 %
    (Sarasota, Knoxville, the two Potomac files) on the whole prior and 50 %, 8 %, 11 % and 11 % on the half; with
    926 m, 76 %, 19 %, 21 % and 21 % and then 96 %, 42 %, 40 % and 40 %. A sixth and seventh parameter (a constant
    east and north offset) were tried on the recordings and changed nothing; so did a range gain and an azimuth
    error that changes with azimuth, fitted to each pair's observations after the fact (the offsets left were
    within 5 % of the same on most pairs and up to 32 % smaller on single ones).
  - **Residual risk.** A pair of radars with fewer than 8 common tracks is judged on the prior, where two aircraft
    under about 0.4 NM apart near the radars (59 and 89 km), and 1.5 NM apart far from them (411 and 452 km), are
    not seen (OA-TRK-431, "Since the calibration"). A site whose radars differ by
    more than those of the four recordings will raise flags on a pair until its calibration is in use. An error of
    a radar that is not one of the five is left in the offset and can raise a flag on one aircraft. On the
    recordings those errors are not a bias of the site (a position or tilt error, which a table by azimuth would
    hold): they are one radar's azimuth on one aircraft for a minute, which other aircraft through the same place
    do not show, and no calibration or table takes them off (OA-TRK-431, Limits; OA-TRK-481 counts the flags).
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `each_calibration_parameter_moves_the_offset_as_its_radar_and_the_velocity_say`,
    `a_new_calibration_holds_the_prior_and_is_used_from_eight_tracks`,
    `a_pair_is_judged_on_the_prior_until_its_calibration_is_in_use_and_then_on_it`,
    `eight_tracks_teach_a_pair_its_bias_and_the_ninth_is_judged_on_it`,
    `a_slot_keeps_its_newest_plots_range_and_azimuth_in_whole_units`, `the_record_is_792_bytes`
    (`core/radar_split.rs`); `two_aircraft_joined_into_one_track_draw_the_two_aircraft_tag`
    (`radar_fusion_tests.rs`).
- **OA-TRK-478** A calibration is learned from the radar-only tracks that both radars of the pair feed, with no
  truth and no setting. A track offers a pair a sample (the joint fit's offset, OA-TRK-476) each time the pair's
  leading radar, the one with the longer scan period (the lower radar at equal periods), has taken 8 more plots
  while both radars hold 8, so no plot of the leading radar is in two samples. Only the first sample a track
  offers a pair in its whole life is a first sample; its later ones are counted (`cal.later`) and left out,
  whether the first was learned from or left out by the gate, and whether or not a radar fell silent on the track
  and came back in between. The track remembers the pairs it has offered in 16 bits, one a pair by the two
  radars' numbers, so two pairs can share a bit and the second of them then gets no sample from that track. A sample is taken in by
  one Kalman update of the five parameters from the prior (OA-TRK-477), and each sample adds a drift of 0.5 m,
  0.0005 degrees and 0.005 s (1 sigma) so that the calibration follows a slow change and never closes. Once the
  calibration is in use, a first sample whose statistic is above 13.8 (the 1e-3 quantile) is counted
  (`cal.gated`) and left out as well, so that two aircraft on one track do not teach the pair that its radars
  differ; the track's turn is then used, so that it is not offered again until noise lets a sample through. At most 256 pairs have a calibration; a pair past that has none and is counted
  (`cal.table_full`). The calibrations are held in the fusion's own struct, in no buffer, so the detector's table
  (6,553,600 bytes) and the evidence table are what they were and nothing grows while they are learned; the struct
  itself is 65,608 bytes larger, which `fusion_network_owned_bytes` counts (the session's reserve for 543 sites is
  69,026,133 bytes with it, under the 83,886,080 of OA-REG-098, and 433,726,653 with registration on, which that
  limit does not cover). They start again
  whenever the detector's table does (`fusion_set_radar_split`, `fusion_restore_tracker`) and are in no checkpoint.
  - **Source.** None; ours.
  - **Our own choice.** Every figure in the requirement. Learning from the traffic instead of a setting was chosen
    because, on the Sarasota recording's plots with one radar's moved 500 m, the same test on a prior wide enough
    to raise as few flags found the offset in 7 windows of 100 and the learned one in 75 (a study outside the
    repository, of single windows), and a fixed setting for each pair is one more thing to be wrong at a site.
    One sample a track: the samples of one track share that track's own error (the floor of OA-TRK-479, which is
    larger than the fit's), so they are not so many independent samples, and a track that is two aircraft would
    teach the pair its own offset. As first built every sample was learned from; with pairs planted in the
    second Potomac file (OA-TRK-481) a planted pair 950 s on one track from the start of the file then gave its
    pair of radars, which 20 tracks crossed in that time, a calibration that expected 229 m of the pair's own
    500 m, and 22 tracks that took no planted plot were flagged where 5 are as recorded; with one sample a track,
    5 are.
  - **Residual risk.** The first 8 tracks of a pair are learned from whatever they are: if several of them are two
    aircraft on one track, the calibration starts wrong and the gate then keeps honest samples out. It
    starts again only as OA-TRK-483 says, which can take many tracks; `cal.gated` rising with `cal.samples` flat is
    the sign. 256 pairs is far fewer than a large network has (543 sites have 18,408 pairs that overlap): the pairs
    past it are judged on the prior for the whole session. A pair of radars that few tracks cross
    learns slowly, and until its calibration is tight its own uncertainty hides a pair of aircraft that a
    well-learned calibration shows. After a restart the calibrations are relearned, and until then the pair is
    judged on the prior.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `a_sample_moves_the_calibration_by_the_gain_and_adds_the_drift`,
    `a_calibration_in_use_leaves_out_a_sample_above_13_8_and_takes_one_at_it`,
    `the_table_of_calibrations_holds_256_pairs_and_counts_the_rest`,
    `a_track_gives_a_pair_a_sample_each_eight_plots_of_the_leading_radar` (`core/radar_split.rs`);
    `the_calibrations_are_learned_in_the_fusion_and_start_again_with_the_table` (`fusion/split_tests.rs`).
- **OA-TRK-479** Each radar's floor, the part of its error on one track that no count of plots and no calibration
  takes away, is the 50 m and 0.05 degrees of before and, along the beam, the error of the height the slant range
  was turned to a ground position with: 60 m and 4 % of the height above the antenna (1 sigma), times the tangent
  of the elevation. A plot with no height of its own was placed with the track's height and says nothing the track
  did not: it is not noted as an applied plot (`no_height`, though it still ends its radar's run of rejected plots)
  and not as a rejected one (`reject_ignored_no_height`).
  - **Source.** A Mode C height is a pressure height, which differs from the true height by the day's pressure and
    temperature (the usual correction is 4 % of height for each 10 degrees C from the standard atmosphere); the 60 m is ours, from
    the recordings, where the range residual of an aircraft against ADS-B grows with elevation.
  - **Our own choice.** The 60 m, the 4 % and leaving heightless plots out.
  - **Residual risk.** A track of primary returns only, or of a transponder with no Mode C, is never tested and
    never flagged. On the Potomac recording 63 of the 166 flagged stretches of the old test with no reference near
    were on such tracks.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `the_floor_adds_the_height_error_along_the_beam`,
    `the_bias_term_is_by_range_and_azimuth_and_not_divided_by_the_plot_count` (`core/radar_split.rs`);
    `the_floor_of_a_plot_is_taken_at_its_height_above_the_antenna`,
    `a_plot_with_no_height_of_its_own_is_counted_and_not_noted` (`fusion/split_tests.rs`).
- **OA-TRK-480** A rejected plot's offset from the track's prediction (OA-TRK-431, rejected plots) has taken from it
  what the calibration expects between the plot's radar and the radar feeding the track (the radar with the most
  applied plots held on it, 4 or more; the first of them on a tie), with the calibration's covariance added. When
  that calibration is not in use nothing is taken, and the covariance added is that of the pair's prior (37.5 m
  and 0.06 degrees for each radar and 1.5 s between them, OA-TRK-477). With no such feeding radar nothing is taken
  and nothing added.
  - **Source.** As OA-TRK-477: a long-range radar's plot of an aircraft that a terminal radar feeds lies a second
    of flight behind the track, was refused by the gate and counted as a second object.
  - **Our own choice.** The choice of the feeding radar, and the same prior for these plots as for two radars'
    applied plots (OA-TRK-477). On 23 Dec 2026 they had the registration prior whole (75 m and 0.12 degrees,
    OA-TRK-445), because a rejected plot is one plot against the track's prediction with no fit of its own, and
    because the first Potomac file as recorded then had 8 tracks flagged on it and 10 on the half. Its price was
    found on 24 Dec. On synthetic aircraft 926 m apart, each seen by one of two near radars with no calibration in
    use, 31 of 39 runs with an aircraft hidden were never flagged where the half prior leaves none, and 8 of 137
    runs with none hidden were flagged where the half prior flags 48 (OA-TRK-431, "Since the calibration"). On the
    four recordings of OA-TRK-481 the half prior changes no figure of the score, as recorded or with pairs planted
    500 m beside (tracks flagged as recorded 0, 21, 3 and 2 on both; of the detector's own counts only the raises
    with pairs planted in the second Potomac file differ, 26 against 24). A pair with no calibration in use is a
    session's first minutes and a pair of radars that seldom share a track. Of the track-seconds with two radars in
    the four recordings, a pair on the prior judges 12, 10, 24 and 24 % in the first 10 minutes and 4, 3, 14 and 13
    % in the first 30; the three pairs of Sarasota and of Knoxville are in use after about a minute, and of the 81
    and 82 pairs of the two Potomac files 32 and 37 are never in use in 45 minutes.
  - **Residual risk.** The prediction's own error is not the feeding radar's alone when three radars feed a track.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `a_rejected_plot_is_expected_where_the_calibration_puts_its_radar_from_the_feeder`
    (`core/radar_split.rs`); `a_rejected_plot_is_judged_with_the_tracks_velocity` and the rejected-plot tests of
    OA-TRK-431 (`fusion/split_tests.rs`); `an_aircraft_hidden_926_m_from_a_track_is_flagged`
    (`tests/radar_split.rs`).
- **OA-TRK-481** `ppb-run split` scores the two-aircraft flag of OA-TRK-431 on a STARS playback file with the ADS-B
  reports withheld from the tracker and used as the truth, and prints counts and seconds only, never an aircraft.
  It runs the session's fusion on the radar plots alone and reports four things. **Flags.** Every stretch of rows
  of a radar-only track with the flag up is judged from the plots the track took from 100 s before the flag to its
  end: a plot is an aircraft's when it lies within 600 m of its ADS-B position at the plot's time and 300 ft of its
  altitude, with no other aircraft within 400 m more. A stretch is *two aircraft* when two aircraft have 3 such
  plots or more each over a common time; else *one aircraft* (with or without another aircraft or STARS track
  within 1 NM) or, with no ADS-B aircraft, by the STARS tracks within 1 NM (two or more, one, none). A track flagged
  in any stretch that is not two aircraft is counted as a false flag, though for a track with no ADS-B aircraft
  that cannot be proved. The lengths of those stretches are given (median, longest, and how many last 30 s or
  more). **Planted pairs.** With `--plant METRES`, every third ADS-B aircraft that two radars each
  gave 20 plots or more is made into two aircraft each seen by one radar: the plots of the radar with the most are
  left, those of the radar with the next most are moved that far to the left of its course (`--along`: behind it),
  and its plots of every other radar are taken out, so noise, bias and time stamps are the recording's own. The
  detector's calibrations in such a run are those the plots as recorded teach: a second fusion of the same settings
  takes them beside the run and its calibrations are put in the run's detector every second, so that no planted pair
  teaches its two radars its own offset. Each
  second in which both radars gave a plot of the pair within 30 s is counted as one track for both (a key took
  plots of both in those 30 s), two tracks, or one aircraft with no track, and the seconds of one track for both
  with the flag up on it are the detection. Of the seconds of one track for both, those in which that track had
  taken 3 plots or more of each aircraft within 40 s are counted apart with their flagged share: the detector
  judges no pair of radars on fewer (OA-TRK-476), and the rest are the first scans of a track taking the second
  aircraft's plots and the 30 s after it took the last. Each pair is listed with its two radars and the tracks
  that had taught those radars' calibration by the end. **Changes of aircraft.** A track whose applied plots are
  10 or more in a row of one ADS-B aircraft (among the plots that are clearly an aircraft's) and then 10 or more
  of another has gone from the first to the second; these are counted with how far apart the two aircraft were
  then, whether the Mode 3/A code changed with it, and whether either flag was up within 60 s after, beside the
  tracks of one aircraft alone whose code changed. **Duplicates.** Pairs of radar-only tracks under 300 m and 100 ft apart
  (both with an altitude, each where its newest row within 15 s puts it) for 10 s in a row or more, and the seconds
  they were.
  - **Source.** The finish line of row w1-10 (7 Dec 2026): the false flags on the NTSB recordings scored and each
    explained. The four recordings are the NTSB dockets' STARS playback files (Knoxville, Sarasota, and Potomac in
    two files); none is in the repository.
  - **Our own choice.** Every figure above, and planting: no radar-only track in any of the recordings holds
    plots of two ADS-B aircraft over a common time (the tracks that hold two do so one after the other), so
    what the flag finds cannot be measured on what was recorded.
  - **Evidence (21 Dec 2026, second round).** Every figure is with registration off (the session's default) and
    the ADS-B reports withheld; the files are Sarasota, Knoxville and the two Potomac files, in that order. The
    tag is `2AC?` from either check. Before is `origin/main` f52cd08.
    **As recorded.** Tracks tagged of 1,059, 5,052, 2,549 and 2,196 radar-only tracks: 23, 134, 226 and 214
    before (597, 5.5 %); now 1, 22, 8 and 5 (36, 0.33 %, 0.010 a track-hour over 3,728 track-hours), and with
    18.4 for every pair (OA-TRK-486) 1, 16, 8 and 5 (30). None is two aircraft: of the 36, 18 are on one ADS-B
    aircraft with nothing within 1 NM, 17 on a track with no ADS-B aircraft and one STARS track and 1 with two;
    24 of the 39 onsets are on rejected plots alone; 1 track (Knoxville) is tagged by the code check. The
    stretches are short: median 3 s, 16 s, 9 s and 2 s, the longest 89 s, 8 of them 30 s or more. Those are the
    stretches before OA-TRK-487; with it, on the same tracks, the median is 3 s, 32 s, 9 s and 2 s, the longest
    144 s, and 13 are 30 s or more.
    **How far apart two aircraft must be for the radars to tell.** For each judged pair of radars with a
    calibration in use, the least separation across the course that is over its threshold (the square root of
    the threshold times the variance of the offset): 10 % of the pair observations, the median and 90 % are
    265, 348 and 516 m at Sarasota; 446, 791 and 1,331 m at Knoxville; 402, 834 and 1,461 m and 397, 841 and
    1,477 m in the Potomac files. So 500 m can be told on 88 %, 17 %, 23 % and 22 % of the observations, 926 m
    on 100 %, 65 %, 57 % and 57 %, and 1,852 m on 100 %, 99 %, 99 % and 98 %.
    **Planted pairs, 500 m beside (69, 53, 75 and 64 pairs).** Two of the kinds were measured again on 22 Dec 2026,
    with OA-TRK-487 and with the scorer put right: it had given planted codes to primary returns, which carry none.
    *Each on a discrete code of its own*, the code rule on (OA-TRK-484): two tracks for 96.8 %, 97.1 %, 98.1 % and
    98.5 % of the time; 1,300, 1,125, 604 and 458 joined seconds are left of about 50,000 a file, with the tag up for
    1.8 %, 3.3 %, 0 % and 0 % of them; the longest time a pair is on one track with no tag is 54, 58, 85 and 30 s.
    *Both on 1200*, the rule on, measured again on 24 Dec 2026 with the calibrations the recording teaches: two
    tracks for 70.7 %, 53.9 %, 87.3 % and 80.5 %; the tag is up for 62.1 %, 46.1 %, 46.6 % and 49.9 % of the joined
    seconds (75.0 %, 61.5 %, 59.1 % and 60.5 % of those in which no other track held a plot of either aircraft: 57,
    47, 26 and 29 pairs have such seconds); 21 of 64, 17 of 51, 17 of 32 and 11 of 31 pairs on one track for 30 s or
    more are never tagged; the longest time a pair is on one track with no tag is 174, 473, 358 and 508 s. So two
    aircraft can be shown as one for minutes with nothing to say so. Few pairs carry each share (at the first
    Potomac file 5 pairs hold about half the seconds): with the pairs drawn again 4,000 times, nine draws in ten put the
    share of the joined seconds at 51 to 70 %, 37 to 54 %, 34 to 56 % and 35 to 61 %. With the planted pairs
    teaching their own radars' calibration, as every other figure of this paragraph was measured, the shares were
    60.7 %, 45.1 %, 41.2 % and 45.2 % and 72 pairs were never tagged: a planted pair gives its own offset as
    a sample to its two radars' calibration, and where few other aircraft teach that pair of radars its tag is late
    or absent. How many pairs are planted changes nothing: the 25 pairs of every ninth aircraft at the first
    Potomac file are tagged for the same seconds when every third is planted. Everything from here to the end of
    this paragraph is of the second round, before both changes, and was not measured again; for pairs on codes of
    their own the old figures were too good. *Each on its own code, second round:* two tracks for 98.5 %, 98.5 %, 98.5 %
    and 98.9 %, where they were two for 71 %, 46 %, 88 % and 80 % without the rule. With
    one radar seeing both: 98.8 %, 96.7 %, 98.5 % and 98.6 %, the longest silence 30, 43, 53 and 44 s. With the
    rule off the tracker joins them as before and the code check tags them: the tag is up for 74.5 %, 79.9 %,
    70.4 % and 71.9 % of the joined seconds (90.6 %, 97.5 %, 90.6 % and 86.0 % of the settled ones), the longest
    silence 92, 78, 96 and 114 s, over 60 s for 2, 7, 4 and 3 pairs. *One on a discrete code and one on 1200*,
    the rule on: two tracks for 98.4 %, 98.5 %, 98.4 % and 98.9 %; longest silence 71, 48, 30 and 30 s (one
    Sarasota pair over 60 s). *Both on 1200, one with no code, or both on one code*: the code says nothing and
    the radars-split flag is all there is: the tag is up for 57.1 %, 39.9 %, 35.4 % and 34.5 % of the joined
    seconds (both on 1200; the other two kinds are within 5 points of it), 70 %, 47 %, 48 % and 43 % of the
    settled ones, and 21 of 63, 12 of 50, 19 of 33 and 11 of 29 pairs on one track for 30 s or more are never
    tagged; with 18.4 for every pair it is 43.8 %, 25.4 %, 26.4 % and 24.5 % and 84 of 175 never tagged (the
    first delivery of this row: 42.9 %, 22.4 %, 36.9 % and 27.2 %, 83 never). Those shares are what the figures
    above allow: 500 m is under what the radars can tell on four fifths of the Knoxville and Potomac
    observations. *One code, 926 m*: two tracks for 97.8 %, 90.3 %, 98.3 % and 95.9 %; of the joined seconds
    4.7 %, 19.5 %, 19.9 % and 48.8 % tagged. *One code, 1,852 m*: two tracks for 97.9 % or more, at most 231
    joined seconds a file, never tagged, the longest 56 s. *One code, 500 ft apart in height*: two tracks for
    96.8 %, 97.5 %, 97.9 % and 97.8 %, and 1,000 ft: 97.4 %, 98.1 %, 97.9 % and 98.1 %; what is left are short
    joins (the longest 53 to 85 s, one pair over 60 s) and is never tagged. *One code, one radar sees both*: two
    tracks for 95.0 %, 82.5 %, 95.2 % and 93.2 %; the 2,912 to 8,096 joined seconds are tagged for 0 to 3 %.
    **Duplicates and changes of aircraft, as recorded.** Duplicate pairs 59 (4,571 s), 294 (30,050 s), 423
    (45,707 s) and 386 (36,360 s), the same before and now with the code rule off, since nothing then moves a
    plot (the seconds are counted run by run; the first delivery's 3,293, 23,939, 34,700 and 28,413 s counted
    each pair's first nine seconds once). With the code rule on: 66 (4,788 s), 304 (29,622 s), 418 (45,250 s)
    and 377 (34,901 s), and 16 more tracks in all of 10,856. Tracks that go from one ADS-B aircraft to another:
    1, 2, 8 and 6 (17, each with a change of code and none tagged) with the rule off; 0, 0, 2 and 1 with it on.
    The code also changes on 112 of the 2,053 tracks of one aircraft alone, which keep their track.
    **Synthetic** (`two_aircraft_report`, the near pair of radars, 6 seeds of 278 s, ten other aircraft flown
    first so that the pair's calibration is in use): with the code rule on, two aircraft on codes of their own or
    one of them on 1200 are never joined, beside each other at 300, 556 and 741 m, crossing at 4, 10 and 45
    degrees, or one overtaking by 4, 10 and 30 m/s. 500 or 1,000 ft apart they are never joined with any codes.
    On one code: beside at 556 m joined all the time and tagged for 79 % (46 % at the first delivery, on a
    harness whose pair began before the calibration was in use), the longest silence 48 s; at 741 m 88 %, 36 s;
    at 300 m 4 %. Crossing at 45 and at 10 degrees: two tracks throughout. Crossing at 4 degrees: joined for
    1,359 s of 1,668 and tagged for 24 % of it (4 % at the first delivery), the longest silence 228 s.
    Overtaking by 30 and 10 m/s: joined for 11 and 111 s, not tagged; by 4 m/s (never more than 560 m ahead
    or behind, along the course, which for these radars is the azimuth): joined throughout and never tagged.
    `radar_split_calibrated_report` (30 seeds): a lone aircraft flagged in none of 1,800 runs; two aircraft
    556 m apart near the radars flagged in 25 of 30 runs with no other traffic (48 % of the joined seconds)
    and 28 of 30 with it (61 %); before, with the fixed allowance, 30 and 29 (67 % and 69 %).
  - **Residual risk.** The tag is a hint, and for two aircraft on one code, on 1200 or without one it is all
    there is: at 500 m, both on 1200, it is up for 46 to 62 % of the time they share a track,
    66 of 178 such pairs are never tagged, and the longest time without it is over 8 minutes. No tagged or untagged case below about 265 m exists on the
    recordings because no pair of their radars can tell less (the figures above); the synthetic pair at 300 m
    is tagged for 4 % of its time. Two aircraft on one code that cross at a shallow angle or overtake slowly
    are joined and mostly silent (the synthetic cases). Each share is of the 31 to 64 pairs a file has on
    one track for 30 s or more and is good to about 8 to 15 points either way. The rate is of these four
    recordings; a site whose radars err in a way the five parameters do not hold will raise more. A track that goes from one aircraft to another
    raises nothing with the code rule off. What the single tracks flagged on these recordings are, and the input
    that would tell them from two aircraft, is in OA-TRK-431 (Limits).
  - **Hazard.** None of its own (a measurement tool); it measures OA-TRK-431 for HZ-SURV-IDENT-001.
  - **Tests.** `split_score::tests` in `tools/oa-ppb/src/split_score.rs`;
    `a_run_with_moved_plots_is_judged_on_the_calibrations_the_recording_teaches` in `tools/oa-ppb/tests/synthetic.rs`;
    `calibrations_put_in_place_are_the_ones_the_detector_holds` in `crates/oa-track/src/shell/fusion/split_tests.rs`.
- **OA-TRK-482** A plot with nothing to judge is no judgement that a track is one aircraft. When an applied plot of
  a radar-only track finds no pair of radars with evidence (OA-TRK-476, OA-TRK-485) and no rejected-plot evidence
  (OA-TRK-431), or has no height of its own (OA-TRK-479), the radars-split flag, its count of plots apart and its
  count of calm plots stay as they are. A raised flag is cleared only by 3 plots in a row that were judged and
  found every pair at or under half its threshold (OA-TRK-487), by fewer than two radars being heard on the track, by the evidence that held it being
  explained (OA-TRK-431), or by the 25th plot in a row with nothing to judge. A radar that gives the track plots
  with no height is heard, not silent (its newest such plot is kept as a count of its scans since its newest plot
  with a height, to 255).
  - **Source.** None; the independent review of 21 Dec 2026: two aircraft whose paths part give no pair with
    evidence for a few plots just as they separate, and three such plots used to clear the flag.
  - **Our own choice.** The 24 plots (`SPLIT_HOLD_PLOTS`): with two radars of 4.6 s that is under a minute, with
    two of 12 s under five.
  - **Residual risk.** A flag raised wrongly on one aircraft stays up to 24 plots longer when its radars then give
    nothing to judge. Three plots apart need no longer be three plots in a row of every kind: plots with nothing
    to judge between them do not start the count again.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `plots_with_nothing_to_judge_hold_the_flag_and_its_counts_and_the_25th_clears_it`,
    `a_plot_with_no_height_keeps_its_radar_heard_and_holds_the_flag` (`core/radar_split.rs`).
- **OA-TRK-483** A calibration that no longer holds starts again. When 8 tracks in a row have had their first
  sample left out by the gate (OA-TRK-478), each lying on the side of what the calibration expects that the ones
  before it lay on (the mean of those before and it make an angle under a right angle), the calibration of that
  pair goes back to the prior, counted (`cal.restarts`), and learns from the next tracks; until 8 of them have
  taught it the pair is judged on the prior (OA-TRK-477), which hides more and flags less. A sample that is
  learned from ends the run, and one on the other side starts a new one. One track never does this: it has one first sample. When
  a radar's registration estimate starts again on a persistent shift (OA-TRK-445, registration on), every pair
  that radar is in starts again at once.
  - **Source.** None; the independent review: a radar that is re-aligned or re-timed would otherwise have every
    honest track left out for good.
  - **Our own choice.** The 8 tracks and the side rule. The 8 samples themselves are not kept, so the calibration
    is learned from the 8 tracks after them, not from them. The fusion has no event for a radar's clock being
    stepped.
  - **Residual risk.** The side is taken in east and north. A clock step moves the offset along each aircraft's
    course, and a turned azimuth moves it opposite ways on opposite sides of the radar, so in traffic that goes both
    ways the tracks do not lie on one side and the run keeps starting over: a simulation of the side rule alone
    needed about 175 tracks in the middle case and 250 on average, not 8. Until the calibration starts again,
    tracks of one aircraft that the two radars feed can be flagged, and for the 8 tracks after it pairs of aircraft under about 0.4 NM are not. A first 8 tracks
    of which several were two aircraft start the calibration wrong (OA-TRK-478); honest tracks are then left
    out until 8 in a row lie on one side, which is 8 tracks when they all do and can be many more (`a_calibration_that_started_wrong_starts_again_and_a_radars_restart_restarts_its_pairs`).
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `eight_tracks_in_a_row_left_out_on_one_side_start_the_calibration_again`,
    `a_calibration_that_started_wrong_starts_again_and_a_radars_restart_restarts_its_pairs`
    (`core/radar_split.rs`).
- **OA-TRK-484** With the code rule on (`fusion_set_code_apart`; off unless set), a plot that is inside the gate
  of a radar-only track is kept off it when its Mode 3/A code says it is another aircraft's, and is left free to
  start a track of its own. Each radar's newest valid code on the track is followed, discrete or not (1200 is a
  code), with the plots in a row that carried it; two in a row make it that radar's steady code, and the plots a
  track began with count. A plot with a valid code is kept off when a different radar has a steady code on the
  track that is not the plot's and has been heard within 3 of its scans, unless this plot's radar gave the track
  that steady code last (the aircraft has changed its code and this radar is the first to say so), or this radar
  has given the track the plot's code for longer than the other radar has given it its own (the track was this
  radar's aircraft first). A stray plot, one farther from the forecast than 1,000 m or 3 standard deviations of
  the track, or more than a scan and a half of its radar after the track's last update, is kept off whenever the
  newest steady code the track has had is not the plot's and no radar of the track has given it the plot's code,
  however long ago that code was seen. A plot with no code, and a track that no radar has had a steady code on,
  are never parted by this rule, and a code never joins a plot to a track (OA-TRK-323).
  - **Source.** None; row w1-10 and its review (21 Dec 2026): two aircraft on codes of their own should not
    become one track at all, and a track that goes from one aircraft to another does so with a change of code.
  - **Our own choice.** Every figure and the two exceptions. Off by default because it changes which plots a
    track takes, so the rows of a recorded run change with it; turning it on is a decision for the product.
  - **Residual risk.** An aircraft that changes its code while its track has gone a scan and a half with no
    update, or in the one scan in which a radar that has not yet fed its track first sees it, gets a second
    track, and the first ends unfed. Two aircraft on one code, both on 1200, or one of them with no code, are
    not parted by it. A radar that reads one aircraft's code wrongly on two plots in a row parts itself from the
    track until it reads it rightly.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `a_plot_with_a_code_another_radar_does_not_give_the_track_is_kept_off`,
    `an_aircraft_that_changes_its_code_keeps_its_track`,
    `a_stray_plot_with_another_code_is_kept_off_and_the_older_radar_keeps_a_joined_track`,
    `the_record_is_still_96_bytes_and_the_flag_is_judged_the_same_with_all` (`core/code_conflict.rs`);
    `two_aircraft_on_codes_of_their_own_stay_two_tracks_with_the_code_rule_on` (`tests/radar_split.rs`).
- **OA-TRK-485** Two radars' plots that lie on no one path are judged as two paths. When the joint fit of a pair
  (OA-TRK-476) is bad on either axis while each radar's own plots inside the span both cover (3 or more of each)
  lie well on a line or a quadratic of their own, the pair's statistic is the larger of two: the offset of the two
  paths at the middle of that span, judged on the calibration as the joint fit's offset is (OA-TRK-477), and the
  chi-square of the difference of the two velocities there (each axis alone, on the two fits' variances and 1 m/s
  for each radar), taken as a share of its own threshold of 100. The pair is evidence only when that is over
  18.4, near the radars too (the 13.8 of OA-TRK-486 is not used here); under it the pair is nothing to judge (OA-TRK-482), since two paths that are close and alike where
  they cross do not show one aircraft.
  - **Source.** None; the review of 21 Dec 2026: two aircraft whose velocities differ, crossing or one overtaking
    the other, fail the joint fit and gave no evidence at all.
  - **Our own choice.** The 1 m/s and the 100. Measured as recorded on a dump of every judged pair: the joint fit
    is bad with both own fits good on 0.2 to 0.4 % of pair observations (63 at Sarasota). Among those the two
    velocities are over 18.4 on 3 plots in a row on 28 tracks at Knoxville, 9 and 6 in the two Potomac files and
    none at Sarasota, over 40 on 6, 0, 2 and 0, and never over 100; the offset of the two paths is over 18.4 on
    3 in a row on 1, 1, 0 and 0. With the velocities judged at 18.4 the tracks flagged as recorded went from 21
    to 45 at Knoxville and from 8 to 18 in the first Potomac file.
  - **Residual risk.** One aircraft in a manoeuvre that neither a line nor a quadratic follows over the common
    span gives nothing to judge. A difference of velocity under about 15 m/s on these radars is not evidence by
    itself; the offset of the two paths then has to be.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `two_paths_of_different_velocity_are_judged_on_their_velocities` (`core/radar_split.rs`).
- **OA-TRK-486** A pair of radars is judged on the threshold 13.8 (the 1e-3 quantile of chi-square with 2 degrees
  of freedom) when both radars' newest plots on the track are under 150 km from them, and on 18.4 (the 1e-4
  quantile) otherwise. The flag's 3 plots in a row and the rest of OA-TRK-431 are unchanged.
  `fusion_set_split_near_chi2` sets the nearer threshold for a measurement (18.4 makes it one threshold).
  - **Source.** None; ours, from the recordings (OA-TRK-481).
  - **Our own choice.** Both figures. The flags that 13.8 adds as recorded are nearly all on tracks that a
    long-range radar sees from 120 to 350 km, where an offset of 500 to 1,400 m stays for a whole track.
  - **Residual risk.** More tracks of one aircraft are flagged than at 18.4 everywhere (OA-TRK-481 gives both).
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `a_pair_near_both_radars_is_judged_on_13_8_and_one_beyond_150_km_on_18_4` (`core/radar_split.rs`).
- **OA-TRK-487** A raised radars-split flag is cleared by plots that agree, not by plots that fall short of raising
  it. An applied plot counts as calm when the largest pair statistic, taken as a share of that pair's own threshold
  (OA-TRK-486), is at or under half of it (9.2 on the 18.4 scale, `SPLIT_CALM_CHI2`); 3 calm plots in a row clear
  the flag as before (OA-TRK-431, OA-TRK-482). A plot whose largest statistic lies between half the threshold and
  the threshold raises nothing, counts as no calm plot and starts the count of calm plots again. Fewer than two
  radars heard on the track clear the flag at once, as before, whatever the last statistic was.
  - **Source.** None; ours. Half of 18.4 is the 1e-2 quantile of chi-square with 2 degrees of freedom: 99
    of 100 observations of one aircraft lie under it, and 97 of 100 under half of 13.8, the threshold near the radars, so a flag raised wrongly on one aircraft is cleared as soon
    as before in nearly every case.
  - **Our own choice.** The half. Measured on the Sarasota recording with pairs planted 500 m beside, both on 1200
    (OA-TRK-481): the pairs that the radars can only just tell sit about the threshold, and the flag used to come
    and go on them. Of the seconds a pair was one track alone, those with no tag after the pair's first tag went
    from 1,076 to 540, and the tag was up for 73.9 % of those seconds where it had been 69.1 %.
  - **Residual risk.** A flag raised wrongly on one aircraft whose two radars go on differing by more than half
    the threshold stays up for as long as they do. On the Knoxville recording as recorded, the code rule on, the same 21
    tracks are flagged as before and the flagged stretches are longer: median 32 s where it was 16 s, longest 141 s
    where it was 89 s. In the first Potomac file the median goes from 3 to 8 s; on Sarasota and in the second
    Potomac file nothing changes.
  - **Hazard.** HZ-SURV-IDENT-001.
  - **Tests.** `a_raised_flag_clears_at_half_the_threshold_and_not_between_it_and_the_threshold`
    (`core/radar_split.rs`).
- **OA-TRK-491** With the time alignment on (`fusion_set_time_align`; off unless set) the fusion keeps for each
  radar the seconds its stamps are from the time of their positions, and where an anonymous plot of that radar
  meets a track it carries the plot's place along the track's velocity over that time, to where the aircraft would
  be at the stamp, and adds (0.25 s x velocity) squared along the velocity to the plot's covariance. The gate, the
  cost and the update take the carried plot, and the radars-split detector judges a rejected plot where it is
  carried to (OA-TRK-480); no stamp is changed, so nothing is late (OA-TRK-088). The plots that
  begin a track are carried by the velocity from the first of them to the last. A plot given to a track of 50 m/s
  or more is a sample, left out beyond 3 s: on a track ADS-B fed within 5 s, of the radar's own number; otherwise,
  when the track's last plot was another radar's within 30 s, of the difference between the two, of which half
  goes to each with opposite signs. Sample n of a radar counts 1/(n+64) of itself, never less than 1/1024. A
  radar is carried once it has 64 samples and its number is 0.5 s or more (it stops under 0.25 s), in
  sixteenths of a second, at most 3 s; the shift in use moves only when the number is a sixteenth or more from
  it. Radars joined by difference samples whom ADS-B never taught use their numbers less the mean of those within
  0.5 s of the least late of them (a radar being carried is one of those only within 0.25 s). With it off no plot is carried and the
  output is the same byte for byte.
  - **Source.** None; row w2-60. Measured on four STARS recordings against their ADS-B reports: the long-range
    radars' plots show the aircraft 1.2 to 1.6 s before their stamps, the terminal radars' 0 to 0.5 s, and a
    second radar's plots then miss the gate of the aircraft's track and begin another.
  - **Our own choice.** Every figure. On those recordings, ADS-B withheld, off against on: pairs of radar-only
    tracks under 300 m and 100 ft for 10 s or more 59, 294, 419 and 386 against 26, 160, 209 and 174; position
    median 82.5, 85.4, 91.4 and 95.4 m against 67.5, 72.2, 81.2 and 86.2 m; tracks that go from one aircraft to
    another 1, 2, 8 and 6 against 0, 2, 5 and 3. Off by default because it changes which plots a track takes, and
    because of the first residual risk.
  - **Residual risk.** One aircraft is flagged as two (OA-TRK-431) more often with it on: 21 tracks against 28 on
    one recording, 2 against 4 and 3 against 4 on two others, none on the fourth. Where the same radars feed the
    track either way, the track now holds plots of a long-range radar that its gate refused before, and those lie
    400 to 1,400 m from the path the other radars give: the detector judges that radar's own error at long
    range, which the refusal used to hide. Two aircraft 500 m beside each other on one track are tagged less
    often with it on (53 % of the time against 38 % on one recording, 55 against 47 and 60 against 58 on two,
    74 against 76 on the fourth), whether the detector is given the plots carried or as they lie; why is not
    known. A radar whose plots never meet another source's track gives no sample: a shift so
    large that its plots miss every gate at the speeds flown is never learned, and one that changes by that much
    is not followed. The part all radars share is not seen without ADS-B. A plot with a Mode S address is neither
    carried nor a sample.
    Whether a live CAT048 feed has the lag of the recordings is not known.
  - **Hazard.** HZ-SURV-ASSOC-001.
  - **Tests.** `a_plot_is_carried_along_the_velocity_over_the_shift_and_widened`,
    `a_track_born_of_a_shifted_radars_plots_starts_where_the_aircraft_is_at_the_stamp`,
    `a_plot_on_a_track_adsb_feeds_teaches_the_radar_its_own_number`,
    `a_plot_after_another_radars_teaches_the_difference_and_keeps_the_sum`,
    `a_number_under_half_a_second_leaves_the_radar_alone`,
    `a_group_adsb_never_taught_uses_the_differences_from_its_least_late_radar`,
    `at_speed_a_late_radar_starts_second_tracks_until_its_shift_is_used`,
    `with_adsb_each_radar_is_found_against_true_time_and_kept_when_adsb_stops` and the others of
    `shell/fusion/time_align_tests.rs`.
- **OA-TRK-492** A layer of paths over the primary returns that no track took and no candidate used
  (`oa_track::primary`). A session with radar fusion run with `--primary-paths`
  gives it those returns, and `ppb-run primary` scores it on a capture. Nothing it finds is shown, it changes no
  track, and no alert net reads it.
  A path is one radar's plots in that radar's plane (slant range taken as ground range), filtered at constant
  velocity (errors 70 m and 0.16 degrees, acceleration 2 m/s2, gate 13.8), one plot a path a call, the cheapest
  pair first; it ends after 3.6 turns with no plot. It begins a target at 8 plots in 10 turns that fit one straight
  line (mean squared residual at most 2) at 25 to 360 m/s, unless it goes with the drift. The drift is the median
  velocity of the radar's paths of the last 10 minutes, each counted once at its first 5 plots in 6 turns that fit,
  and is known when there are 8 or more and half lie within 15 m/s of it. A path within 30 m/s of it is held back,
  counted, and kept where a caller reads its state and newest plots. The pool is allocated whole at the start; full,
  it sheds a path of the fewest plots and counts it, and a plot no path can hold is counted.
  - **Limits.** An aircraft that flies within 30 m/s of the drift is held back until it turns, and one under 25 m/s
    is never shown. A radar keeps its 256 newest drift samples, a plot is judged against its 8 cheapest paths,
    paths of 32 plots or more are shed as equals, and a radar's paths end only when its next plots arrive.
  - **In a session.** The option is off unless asked and needs `--radar-fusion`; off, nothing is reserved and every
    output byte is that of a run without it. It is written in the input log's radar record, so a replay and a standby
    run with it. The fusion hands over a primary-only plot once, when its fate is final: after its second if no track
    took it and no candidate used it, or, for a plot a candidate used, 5 of its radar's periods on if the candidate
    has become no track. The session offers them after the fusion's step, a radar's second a call, in time order; a
    second whose plots come in two steps is two calls, so a plot of the first call takes a path before a cheaper one
    of the second can. A late plot ends no path
    and joins none; it starts one of its own, which the next plots end. The pool holds 49,152 paths, 12.9 MB at 544 radars.
    The counts are written to `primary-paths.tsv` and said in one line on the console when the run ends.
  - **Limits of a session.** A plot the fusion drops before its second is processed (over a queue, too old, a copy)
    is not handed over. At most 16,384 plots wait for the session and 8,192 on candidates; one over is counted, and
    one over the second bound is handed over though a candidate used it. A plot given back by a candidate comes too
    late to join a path. The pool is not in the state digest: a session with radar fusion has no transaction
    checkpoint, and a replay of the log builds the pool again.
  - **Source.** None; row w4-22. The figures were chosen by counting on recordings of public NTSB dockets.
  - **Hazard.** None while nothing shows a target: it reads what the fusion left and writes only its own counts.
  - **Tests.** `a_straight_flight_begins_at_its_eighth_plot_and_not_before`,
    `eight_plots_over_eleven_turns_begin_nothing`, `a_path_under_the_least_speed_begins_nothing`,
    `plots_to_either_side_of_a_line_in_turn_begin_nothing`,
    `a_path_that_goes_with_the_drift_is_held_counted_and_readable`, `seven_paths_make_no_drift_and_eight_do`,
    `paths_that_ended_over_ten_minutes_ago_make_no_drift`, `a_flight_across_north_is_one_path`,
    `two_crossing_flights_keep_their_own_plots`,
    `a_plot_near_more_paths_than_it_is_judged_against_joins_the_cheapest`,
    `a_full_pool_sheds_the_shortest_path_and_the_counts_add_up`,
    `the_same_plots_twice_begin_the_same_targets_bit_for_bit` (`core/primary/tests.rs`);
    `an_aircraft_with_no_transponder_begins_and_no_plot_of_a_tracked_one_is_offered` (`oa-ppb` `tests/primary.rs`);
    `the_plots_no_track_took_are_handed_over_once_and_no_others`,
    `the_hand_over_is_empty_and_takes_no_bytes_until_it_is_turned_on`, `a_full_list_drops_the_plot_and_counts_it`,
    `a_candidate_that_makes_no_track_gives_its_plots_back_in_the_run`
    (`oa-track` `shell/fusion/`); `a_primary_only_aircraft_begins_one_target_live_replayed_and_taken_over`,
    `a_late_plot_neither_ends_nor_breaks_a_path`,
    `a_call_or_a_pool_that_is_full_counts_what_it_cannot_hold_and_goes_on` (`oa-regional-session`).
