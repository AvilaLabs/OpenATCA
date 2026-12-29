# Regional session

## Regional offline integration (tools/oa-regional-session)

This is a bounded normalized-input composition, not facility, deadline or operational qualification.

- **OA-REG-001** Authoritative normalized flight updates execute actual flight operations; offer and acceptance preserve current ownership, and only a valid take transfers it. Clearances and stale refusals retain source evidence.
- **OA-REG-002** Track/flight joins use positive full aircraft addresses and retain all claimants; ambiguous joins and future snapshots cannot select a flight for prediction.
  - **Which claimants decide.** Which plan an aircraft flies is open when two flying plans (proposed, active or
    departed) claim its address. A dropped, completed or cancelled plan beside exactly one flying does not count: the
    flying one is the claimant, and its callsign must still corroborate it. With none flying, every claimant counts.
    The count the decision was made on is the one the frame's row and the record carry. Tests:
    `a_plan_not_flying_beside_one_that_flies_does_not_make_the_address_ambiguous`,
    `two_flying_plans_are_ambiguous_and_plans_none_of_which_flies_count_as_before`,
    `a_dropped_plan_takes_no_mark_off_a_flying_flight_and_a_dropped_flight_shares_none`.
  - **A flight message that is not a restatement renews the flight's lease (row w2-51).** A flight is held current for
    the join by the receipt of the last flight message that changed the flight table (`Outcome::Applied`) and was itself
    current (its source time within the tracker's drop time of its receipt: 60 s, or 120 s in the archived-hour timing
    profile; for a liveness operation, the 90 s below). A message that restates what the
    table holds never renews it, and nothing below changes that (tests
    `stale_same_value_flight_restatement_cannot_refresh_identity_lease` and
    `flight_lease_uses_raw_receipt_at_the_120_second_freshness_boundary` stand as they were). The SFDPS adapter now makes,
    for each message that states the plan proposed or active, one liveness operation (`OP_LIVE`, input-log flight
    operation tag 19, wire word `LIVE`) with the message's own time and no plan field: the flight source still reports
    the flight. The flight table applies it only when its time is at least 10 s (`LIVE_STEP_MS`, **ours**) after the
    time of the last one applied for the flight; a time that is equal, less than 10 s later or earlier restates
    (`Unchanged`) and never moves the stamp back. A flight that has ended takes none (refused as terminal and counted).
    The source for the two numbers working together: in the 10 December 2026 hour the position report `TH` of an active
    ZJX flight came every 11.0 s at the median of 250,852 gaps (95th percentile 34.5 s, 263 gaps over 120 s), so a step
    of 10 s keeps the operations to about one for each flight each 10 s while the lease is renewed many times over;
    the plan-bearing kinds come every 116 to 283 s at the median and could not hold a 120 s lease. 96.8 per cent of
    consecutive `TH` rows of a flight carry a later time, 3.2 per cent an earlier one (out of order, restated, so never
    renewing) and 10 an equal one. The wire word is additive: an old reader refuses the tag by name
    (`UnknownTag("flight operation", 19)`) and a log with none reads as it did. The input log's header magic and the
    frame-state version are not changed, as for the aircraft-type operation (tag 18). The flight record grew from 800 to
    816 bytes and the operation count from 20 to 21; the digests and reserved-byte pins that move are listed with the
    change. Tests: `a_later_flight_source_message_renews_the_lease_and_a_restatement_does_not` (a later time renews; an
    equal time, one 9.999 s later and an earlier one do not and the stamp does not move back; exactly 10 s later does; a
    time 10 s later but older than the drop time at its receipt is applied and leaves the lease),
    `a_liveness_time_is_applied_only_when_ten_seconds_later_and_never_moves_the_stamp_back`,
    `liveness_never_changes_a_plan_field`, `a_flight_whose_plans_ended_takes_no_liveness`, and the adapter's
    `a_message_stating_the_plan_active_or_proposed_makes_one_liveness_operation_of_its_time`.
  - **The age limit of a liveness operation is 90 s (row w2-51, ours).** An SFDPS message reaches the recorder about
    65 s after the moment it describes: receipt minus source time was 62.0 to 64.9 s at the median, p95 about 68 s and at
    most 69.6 s on the 10 December 2026 hour (segments 1, 6 and 7 of the day, 00:00 to 02:00, 14:45 to 16:37 and
    16:37 to 18:30 UTC, every 6th `TH` row). The `TH` position is current at the time it describes and late at
    receipt: against the ADS-B track of the same Mode S address, its median distance was about 120 m (115 to 128 m) at its
    position time, about 1 km at its source time (the source time is a steady 7.2 s after the position time), and 13.1 to
    14.1 km at its receipt; scanning the lag behind receipt, the median error is least at a lag of 65 to 70 s (460 to
    560 m). So the source time is not offset: the delivery is late, by about 70 s from the position time. The split of
    that delay, measured on the frames' JMS time (all 133,717 frames of the hour carry one): JMS time minus source time, the FAA
    side, was 2.0 s at the median (p95 3.7 s, largest 6.6 s), and receipt minus JMS time, from the broker's stamp to our
    recorder, 61.8 s (p95 63.7 s, largest 66.1 s); the JMS time is the provider's send stamp, so the 62 s is spent in
    delivery to the recorder (the broker's queue, the transport, our consumer) and not in the FAA's own processing, and
    which of those is not known. With the tracker's 60 s drop, only 520 of 95,647 applied
    liveness operations renewed a lease (one in 184). A liveness operation therefore renews the lease when its source
    time is at most 90 s older than its receipt (`LIVE_MAX_AGE_NS`, **ours**: the measured largest lag, 69.6 s, and a
    margin of about 20 s), for this one source. Every other flight message keeps the tracker's drop time (60 s; 120 s in
    the archived-hour profile, which is not touched). A liveness operation older than 90 s is applied and does not renew;
    the run report counts each one as too old. Tests:
    `a_liveness_time_up_to_90_seconds_old_renews_and_a_plan_field_keeps_the_60_second_drop` (89 s and exactly 90 s
    renew; 91 s does not and is counted; a plan-field operation 61 s old is applied and does not renew, one 59 s old
    does) and `a_later_flight_source_message_renews_the_lease_and_a_restatement_does_not` (the 10 s step).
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
- **OA-REG-016** The operated recorded-session console caps action parsing, inserts explicitly bound local commands in source order with sequence audit, refuses stale or ambiguous targets, and closes a manifest only after frame and journal files are durably written. Script-mode CLI tests verify accepted commands, visible refusals and every listed output hash; native input is accepted only on the active VT and idle polling is not input loss. On an active display the first VT service of a pass waits 0 ms and the key read waits at most 25 ms, so a key never waits behind the VT signal poll; a VT signal is still seen within 25 ms and before any key is dispatched, and every other lifecycle keeps the 25 ms wait. The picture is presented when the key read finds nothing queued or after 8 records handled since the last present, never in between; only an idle pass that waited the full 25 ms is charged, against a limit of 3,000 charged passes in any 60 s window (at most 2,400 such passes fit in one, from the 25 ms wait); the session has no limit on its length, and the idle limit still ends an unattended console. While its terminal is away the console draws nothing and takes no key; it settles the entries that wait for their record and tells a write that fails when it fails (journal and stderr), and steps no frame, for a frame is stepped by an entered `NEXT` only. The idle limit counts only the time in which the terminal is the console's own and starts again at its return. The journal says at the return how long the terminal was away, and a console row drawn while it was away stays on the scope.
- **OA-REG-017** Recorded ADS-B source rows and SFDPS decoded rows are classified before normalized output is committed. A refused item retains a source-local frame/row locator and class-partition accounting; healthy sibling items continue, while queue overflow is surfaced as immediate manual handling. Classification occurs after bounded work and is not parser preemption.
- **OA-REG-018** Runtime flight, route, and surveillance items are staged before accepted state mutation. Known malformed, unsupported, and bounded-capacity refusals enter class-partitioned quarantine without changing that item's accepted state; a following healthy item may commit. A rejected filed-route amendment retains a bounded full-key availability fence for as-of queries, so no older route becomes current at a cutoff after the refusal. A step changes the runtime in place, with no copy: every malformed, unsupported or capacity refusal of a batch is decided before its first item changes any state, so a refused batch leaves the runtime unchanged and the next frame is accepted. Any failure after the first change fails the session: no later frame, pixel or receipt is served from it, and it is rebuilt from the admitted input prefix (OA-REG-006). A partly applied step is never served. Quarantine timing is observational and does not preempt work.
  - **Route store retirement.** The route store has no lifetime count. Once every 60 s of receipt time, one pass
    over its tables retires a route revision available more than 24 h before, a refusal fence and a cursor as old,
    in both profiles, so a run of any length does not refuse a revision for the number before it. What goes is
    recorded in the key's one history expiry (a lookup of it reports `Doubtful`, never no route), kept 24 h more,
    and a lookup before the 24 h watermark is expired. A revision whose key has no room for a history expiry
    stays until there is room. The tables hold what 48 hours of flights hold: the capacity is a limit on flights
    at once, not on flights in all.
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
  - **First report.** An aircraft tracked but with no ground record yet is given one by its first ground report, as
    airborne at the time of the newest ADS-B report its track took, so an older ground report is stale. With the
    radar fusion that is the ordinary case: a track is confirmed in the frame's advance, after its reports were
    offered. When the table of records is full, one for each track place, that report alone is set aside, counted by
    its reason (`REASON_RESOURCE_LIMIT`), and the step goes on; so is any ground report the stage refuses.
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
  - **Vertical rate.** A vertical rate outside plus or minus 30,000 ft/min, with the altitude in
    bounds, is dropped alone and counted in `vertical_rate_out_of_range`; the position and altitude
    are kept. Before, such a report was refused whole: in the real 17 Nov 21Z hour, 852 reports
    with good positions were lost this way.
- **OA-REG-028** Barometric evidence older than 600 s, the longest age any MSAW consumer accepts, is
  pruned each frame, whether or not the address still has a track. The table has no size bound and
  no lifetime count stops it: it holds the addresses of the last 600 s and so stays flat however many
  addresses the session sees. Every address that expires is counted, and the count is written at
  close to the manifest as `baro_evidence_expired`. `baro_table_full` stays in the frame and is
  0 but for the changes the record of a session with radar had no room for (OA-REG-098).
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
  `FEED <feed> UP 2` where it resumes; the batch and window importers write the same rows. While every
  feed that has supplied data is down, tracks and the nets are withheld.
  - **A gap over 60 s.** A session whose input stops goes on from the first cutoff after the gap, however long it was and
    whether or not a feed was said to be down. The tracks older than the drop age are dropped, by the tracker's own rule, and
    counted as `tracks_dropped_in_outage`. The first frame after it, and each until the tracker takes a report again, gives the
    surveillance feed as lost, with its age (status kind 8), and withholds tracks and the nets, so no alert is published from
    data of before the gap. The aircraft are new tracks, shown as they are confirmed, by the third cutoff at one report a second.
  - **Limit.** The next cutoff must be later than the last one taken. After a cutoff whose time was wrongly far ahead, the right
    ones are refused until the input's time has passed it.
- **OA-REG-036** Every tracker counter is published in the frame index (cumulative and as the frame's
  change), the compact report and the hour summary; a test names every field, so a new counter cannot
  go unpublished.
- **OA-REG-037** Aircraft the tracker refused for capacity, numerical failure or a non-finite
  covariance, and tentative tracks whose confirmation window expired, are counted per frame as
  distinct aircraft (or events, marked as such, when an event names none). Any count above zero shows
  `TRACKS NOT SHOWN <n>` and degrades conflict alert and MSAW for that frame as input missing.
  Aircraft that nothing backs and the tracker refused or held to keep its table for others (the pool of
  their source was full, or the free places were down to the reserve; OA-TRK-450) are counted in the
  same figure, and when there are any the notice reads `TRACKS NOT SHOWN <n> TABLE FULL <a> FLOOD HELD <b>`,
  with `a` the aircraft refused for a full table and `b` those refused or held by the flood rule; with none
  held the wording is the one above. Tests: `flood_notice_tests.rs`.
- **OA-REG-038** Each frame, every live confirmed track without a row for the nets is counted as
  `live_without_row` and joins the count of OA-REG-037.
- **OA-REG-039** A track dropped at its coast limit is counted as `tracks_dropped`. One that was in an
  open conflict alert (suppressed included) or terrain alert is counted as `alerting_track_dropped`
  and shown as `ALERT TRACK LOST <callsign|address>` for 10 s.
- **OA-REG-040** The frame index and compact report carry the track feed state, the track, CA and
  MSAW product states, the withheld counts, source clock regressions, off-map alerts and the CA work
  and input shortfalls.
- **OA-REG-061** The `scale_tracks` profile holds 12,288 simultaneous tracks. On the pinned
  10,000-aircraft load, every frame keeps all 10,000 tracks with every loss and refusal count at
  zero, and a 60 s receipt gap at that load is accepted. Drawing the scope at this load is not
  covered. The default run profile, and the operated console profile built on it, carry the same
  track table (12,288), with the drain rows, alert and candidate tables, conflict-alert work budget,
  flight table (8,192), receipt cutoff limit (8,192 events) and event total sized to match. They keep
  the 512-frame retention and the drawn scope. They reserve about 121 MiB where the former 32-track
  default reserved about 13 MiB, and the console writes all of it at start (OA-REG-063). The
  conflict probe's tables are outside that figure: about 110 MiB more at 8,192 flights, which the
  console also writes at start and counts in its start line. The operated console has no option to
  choose a smaller profile.
- **OA-REG-062** In a recorded hour the session keeps, for each conflict alert, the first frame time at
  which each candidate presentation rule would have shown it: the conflict held for 0, 3, 6, 12 or 24 s;
  a time to loss of 30 s or less; loss current; or doubt (rate unknown, a cycle kept alive unevaluated, or
  input lost in the frame). The measurement changes no output: the scope, the open alerts and every
  existing line of the hour's files are those of a run without it. Each closed alert, and each still open
  at the end, is written to `ca_onsets.tsv`; the hour summary counts, per candidate, the alerts, the
  transients, the delay (p50, p95, maximum) and the alerts presented after loss. An alert the bounded
  table could not hold is counted, never dropped silently.
- **OA-REG-063** The operated console profile writes one value into every page of each reserved
  table's spare capacity once at start, before any input, so table use after start causes no page
  fault; every other profile leaves this off. At start the console prints one line with the bytes
  reserved, the bytes so written and the operating-system memory ceiling, or `unknown` when none is
  readable. The ceiling is read from the process's own cgroup `memory.max`; `max`, a missing or
  unreadable file, and text that is not a number all read as unknown. Writing pages changes no
  table's length or contents.
- **OA-REG-064** Memory is written as it is used, never ahead of it, and every table is sized from
  measured peaks.
  - **Written on use.** The tracker's rollback snapshot pool and the flight table write an entry
    the first time it is issued, not at start, and the tracker's filter, anchor and measurement
    ring tables write a slot when a track first begins in it. Each gives the same entries, output
    rows, refusals, digests and audits as tables written whole.
  - **Evidence rows.** A flight evidence row holds its flight view and trajectory only when the
    track matched a plan, so a row is at most 112 bytes; its text and comparisons are unchanged.
  - **Sizes.** The scale profile's candidate-pair table holds the smaller of the pairs one cycle can
    find and 1,048,576. A full table keeps the nearest pairs and counts the rest as dropped. Its
    open-alert table holds 32,768. Both are more than 4 times the peaks of the densest measured
    10,000-aircraft load.
  - **One frame of output.** The tracker's output table holds the rows stamped at the frame's own
    time, one tick of every live track plus the cutoff's update rows (20,480 at 12,288 tracks; it
    was 745,472). Older rows of a receipt gap are not stored, so a 60 s gap still fits; a frame
    with more rows overflows, is counted and is refused as before. The per-frame flight evidence
    table is sized to the tracks the frame exports, not the profile's track capacity.
  - **Reused buffers.** The step's event buffer and the frame's snapshot, alert and terrain rows
    are kept by the runtime between steps and emptied before reuse, with the same capacities and
    refusals as new ones.
  - **Pressure-setting lookups.** The terrain warning's two lookup caches hold only the current
    5 minute bucket, and each reserves room for 65,536 cells at the start, about twice the 31,157 cells of
    the busiest bucket of the 13 November 2026 whole-US hour. A newer bucket empties a cache. A lookup
    that does not fit, or that is for an older bucket, is computed and not kept, and is counted; the
    answer is the same either way.
  - **Evidence.** On the pinned 10,000-aircraft load, peak resident memory fell from 98,700 KiB to
    52,620 KiB on the GitHub runner, with the scale output and every recorded frame digest
    unchanged.
  - **Scale run buffers.** The synthetic scale run hands each frame's rows back to the runtime and
    builds each second's batch in buffers kept from the second before, and the terrain-warning
    lists of a cycle's frame and the flight operations of a cutoff are kept the same way, so a
    second allocates no block of the size of its rows. The rows, the batches and every frame
    digest are the same.
  - **Allocator setting.** On Linux with glibc, the session programs (`oa-regional-session`,
    `oa-regional-console`, `regional-recording-import`, `regional-scale-load` and its recovery
    worker) fix the large-block threshold at 131,072 bytes (`mallopt`, `M_MMAP_THRESHOLD`) as the
    first thing in `main`, which also switches off glibc's dynamic raising of it, and keep up to
    4 MiB of free space at the top of the heap (`M_TRIM_THRESHOLD`) instead of giving it back and
    faulting it in again. A large block of
    a frame is then mapped on its own and given back whole when freed, not left in the heap. The
    call is refused with one line on standard error, and the program goes on. On any other target it
    does nothing. No frame, digest, log or bundle moves.
- **OA-REG-065** A recording that carries radar is an `OA-RS 2` file. Its second line binds the
  radar site table by SHA-256 and file name, and each radar row carries a receipt time, the
  sensor's SAC and SIC, and one CAT048 block of one record as the sensor sent it. Before the session
  reads it, the radar rows are taken out and the header is written back as `OA-RS 1`, every other row
  byte for byte, so frames, tracks and alerts are the same bits with radar present or absent. A
  malformed radar row is refused with its line number; a line that only starts like one is an
  ordinary line. At most 8,388,608 radar rows, 256-byte blocks and 4,096 sites are read.
- **OA-REG-066** The radar side is admitted on its own: each row is decoded by the one CAT048
  decoder, its time of day checked to within 10 s of its receipt (a placeholder until a source gives
  a plot latency bound), and every outcome counted once per sensor. Each frame publishes per sensor
  its admitted and refused counts and its state in `radar-frames.tsv`, as state changes, minute totals
  and frame totals.
- **OA-REG-067** A radar's liveness comes from its CAT034 north markers, one per antenna
  revolution, never from its plots, so a healthy radar over empty sky stays up. A sensor is lost when
  more than 3 of its scan periods pass with no north marker, and up again when markers resume. It is
  degraded over a window of 10 scan periods with at least 10 plot rows when more than half of them
  were refused, until its plots are good again. The 3, 10, 10 and half are placeholders until
  sourced.
- **OA-REG-068** The recording importer merges radar into a version-2 recording from a site table
  and its CAT048 files, builds the recording and its evidence before writing anything, and refuses
  the import when the table is bad, a radar option is repeated or incomplete, or a file is past its
  size limit (268,435,456 bytes, at most 4,096 files). Leaving out ADS-B removes the surveillance rows,
  so a radar-only recording can be made.
- **OA-REG-069** `regional-scale-load --clip FILE` runs a recorded ADS-B clip through the same
  normalizer, runtime, profile and measurement as the synthetic load: one receipt cutoff per
  second, counted from the clip's first cutoff, with empty seconds ticked. A receipt off the
  one-second grid or out of order is refused and the run fails naming its second; a failed feed
  fails the run, and only the run's own stop at `--to` ends it cleanly. `--from` and `--to` set the
  window. The report gives the frame times in microseconds, the peaks, and each frame's counts and
  warnings added to the totals, with warnings grouped by their first characters up to a cap of
  kinds. `--progress` prints a line every tenth frame. A drawn run writes the frames named by
  `--snap` and, after the warmup and with `--out`, the busiest frame. With `--msaw` the synthetic
  terrain warning table is sized to its composed allowance, never above the row capacity. Wall time
  and memory are measurements only. `--size WIDTHxHEIGHT` (each 1 to 16384) draws at that frame
  size in place of the profile's own.
- **OA-REG-070** `regional-scale-load --memory` reports, per structure, the reserved capacity and
  the largest use seen at the end of any frame, from each buffer's own capacity and length and
  `size_of`; what it cannot see (another crate's private buffers, hash and tree map overhead,
  temporaries inside a step) is named in the row and the trailer, never estimated. `--heap` adds
  resident memory by mapping, and attributes it to the named buffers by address. `--stages`
  prints each stage's time by traffic level. `--stages` also turns on the stage clock, which
  brackets the stages inside one step: the tracker advance, row preparation, conflict alert, MSAW,
  scope build, declutter, raster and digest, and the step's other parts (plan, applying events, frame
  setup, the finish, flight rows, controller views, flight data, final monitor, conflict probe,
  the controls redraw and its own placement, raster and digest, frame assembly), and the copy of
  each tracker output row into the frame's snapshot, timed by itself inside row preparation. It
  prints one row per stage and a row for the step time that is in no stage, so the rows add up to the step. It
  also prints, per declutter pass, how many blocks were handled, how many skipped the clear-place
  search on a flag kept from the pass before, and how many were found with every place taken. A bracket inside another is charged to
  the inner stage only, so no time is counted twice. With the clock off a bracket reads one flag
  and no clock. The CI time-budget check judges each stage row against the merge base by its
  share of the step, and reports without judging a stage the base does not print. The sampler and
  the stage clock only read: a run with either computes the same frames as a run without it.
- **OA-REG-071** One flight plan or message the session cannot use stops nothing else. A route
  with no full flight key, an unresolvable or ambiguous fix, or more route points than the bound is
  set aside alone in the flight-data quarantine, counted by reason, and the rest of its batch
  commits; a keyless route takes no availability fence. The quarantine holds 128 entries per source,
  and one more is counted as a manual-handling event, never a stop. The next frame's status strip
  shows `REFUSED <plan id or address> <reason> [+n]`, cut to the strip's width, and the frame's
  warnings carry the same text; with nothing refused the strip and frame are unchanged. A plan
  through 300 fixes at 60,000 ft and a plan whose airway entry and exit two points both satisfy,
  rebuilt from the public accounts of ERAM Los Angeles 2014 and NATS 2023, are set aside while the
  other flights' tracks, flight data and operations stay identical to a run without them.
- **OA-REG-072** A session input row that does not parse (route text over its 256-byte bound, a
  wrong field count, an unknown keyword, a bad number) is not admitted as an event, and the run
  goes on: it is set aside as INPUT INVALID by its line number and the parse error's kind, never its
  text, counted, and shown on the next frame's strip as `REFUSED LINE <n> INPUT INVALID [+n]`. The
  row log keeps 128 rows and counts the rest. A broken header, a size or
  event-count limit, a receipt out of order, a sealed time, or a source time after its receipt still
  stops the run. The `run` command and operator replay follow this; the strict parser is
  unchanged.
  - **Every reader.** The `stage` command, the recorded-hour reader (its check before the run and
    its streaming pass alike) and the radar rows of a version-2 recording follow the same rule. A
    radar row that does not parse is set aside as `RadarBadRow`, or as `RadarRowTooLong` when it is
    over the 768-byte line limit, and is shown on the strip in the same way. Radar rows come first in
    the list of 128, then the other rows, and the rest are counted.
  - **Line numbers.** Every set-aside row and every message that names a line gives the line's number
    in the file as read, counting the header and any radar rows, so a technician finds it in the file
    they hold.
  - **Stage report.** The `stage` command's report carries `rows_set_aside <n>` and one
    `row_set_aside <line> <kind>` line for each row listed, and only when a row was set aside; the
    report of a clean input is unchanged byte for byte.
  - **Lines that are not UTF-8.** Every reader above reads its lines as bytes. A line that is not
    valid UTF-8 (a stray byte, a sequence cut by the line break, an over-long encoding) is set aside
    as `NotUtf8` by its line number in the file, counted and shown on the strip like any other row
    that does not parse, with its place in the 128 and its count beyond them. A CRLF file is the
    same, and the other lines are read exactly as they are without it. A header or sites row that is
    not UTF-8 is a broken header and still stops the run, and the strict parser is unchanged.
    The configuration files read at the start (sectors, CRDA, code bank, MSAW inputs) are not rows
    of a recording: one that is not UTF-8 is refused whole, as one line that does not parse is. The
    refusal names the file and the line number of the first byte that is not UTF-8 (`<file>:
    sector config line 3: not UTF-8`), and the sector, CRDA, code bank, script, performance
    manifest, MSAW input and session manifest readers do the same, as do the scope replay position
    profile and raw witness and the certification roster and observations.
- **OA-REG-073** Every 5 frames the session runs the conflict probe over the active flights' 20-minute
  trajectories. It reports a pair in loss when the two flights are predicted within 9,260 m and the pair's vertical
  minimum, 1,000 ft or that of conflict alert's volumes where it is larger, at the same instant. One cycle does at most a fixed amount of work, set from the measured cost of the
  worst pair with a twofold margin. Pairs are evaluated in the order of the earliest time at which each
  can be inside its minimum, taken from the two flights' boxes in each 30 s of the prediction, and of the
  pairs that can be at the same time the closest now first; a pair not evaluated in a cycle is never
  reported clear. The time is a lower bound, to 30 s: a pair ordered early may lose separation late or
  never, and a later loss can still be left out. While any pair is left out, the safety banner shows
  `PROBE DEGRADED: <n> PAIRS NOT EVALUATED`. While special-use volumes are not loaded, it shows
  `PROBE: SUA NOT LOADED (<k>)`.
  - **The vertical minimum is conflict alert's, by segment.** For each segment of the prediction (30 s at most) it is the largest
    that the volumes conflict alert runs on (OA-CA-008) give any place and altitude of either aircraft or of their midpoint
    during it, and never under 1,000 ft. A place too far below the higher aircraft for a loss by any volume's minimum is
    left out. So a pair is judged at 2,000 ft on every segment in which either is in a preset's upper
    volume, one that climbs into it during the look-ahead too, unless a volume listed before it holds the place: the first
    that holds a place gives its minimum, as in conflict alert, a smaller one too. The level is the preset's and not the
    probe's, and a session with no preset has no 2,000 ft. Where a
    volume's edge crosses a segment, the larger minimum holds for the whole of it.
  - **The horizontal minimum is a constant.** 5 NM holds at every place, inside a 3 NM area too, where conflict alert may judge
    at 3 NM (OA-CA-070): the probe reports pairs there that the alert does not.
  - **A pair the alert list shows is never answered clear.** The probe says nothing of a pair it finds clear, so
    a pair that the conflict-alert list shows in that frame, and that the probe predicts no loss for or did not
    evaluate, is listed on both flights as open, naming the other: `CA ALERT OPEN` on the presentation interface, with
    no time to loss. An alert only held, and one suppressed, is not listed so. The probe knows only aircraft that have
    a flight row, so it says nothing of an alert with any other
    (`a_shown_alert_the_probe_does_not_report_is_listed_on_both_flights_as_open`,
    `a_pair_conflict_alert_only_holds_is_not_listed_as_open`). A flight that is not probed is listed as not probed.
    The trial-plan function (`probe_trial_plan`) is a library call with no conflict-alert state, and no surface of a
    running session asks it.
  - **The height allowance for a coasting track is conflict alert's.** For each of the two tracks that conflict
    alert has coasting or uncertain, the vertical minimum is 100 ft larger (`COAST_V_ALLOWANCE_FT`)
    (`the_probe_widens_for_a_coasting_track_as_conflict_alert_does`).
  - **Limits: where the probe predicts no loss and conflict alert alerts.** Two differences stay, and both are meant.
    A flight without an altitude or a climb rate has no prediction and is listed as not probed, never as clear. One
    the tracker has a rate for is predicted by that one rate, however uncertain, where conflict alert tests a range
    of rates or goes by the horizontal alone. And conflict alert keeps an alert, and the minima of the place a pair
    is now, for 120 s, where the probe holds nothing from one cycle to the next: a pair that leaves a volume with a
    larger minimum during the look-ahead is judged by the minima of where it then is. The probe takes no account of
    an altitude that has aged beyond the allowance above.
  - **Limits: the budget (open item `CA-PROBE-BUDGET-WIDER-MINIMUM`).** A pair that needs the larger minimum takes work from
    pairs that could lose separation later. The order is by the earliest time at which each pair can be inside its
    minimum, to 30 s, a lower bound: a pair ordered early may lose separation late or never. The first pair that does
    not fit leaves every later one out. Each is counted as not evaluated.
  - **The oldest track the probe predicts from (Connor, 12 Dec 2026, replacing the fixed 5 s).** A track is stale, and the
    flight is not probed (`StaleTrack`), once its age at the cutoff (the cutoff less the newest source time) is over the
    larger of `MIN_TRACK_AGE_MS` (5 s) and `STALE_INTERVALS` (2) times the expected update interval of its source
    (`max_track_age_ms`). The interval is declared by the run for its surveillance source (`--source-interval-ms`,
    `regional_set_source_interval_ms`), never read off the data, and defaults to `LIVE_ADSB_INTERVAL_MS`, 1 s, so live
    ADS-B and MLAT keep 5 s. `EN_ROUTE_RADAR_INTERVAL_MS`, 12 s, gives 24 s: **Estimate**, the usual long-range antenna
    period recalled, not yet checked against a published FAA figure; next step: cite the ARSR performance specification
    or the FAA en-route surveillance order. `ADSBLOL_ARCHIVE_INTERVAL_MS`, 20 s, gives 40 s: the longest gap the thinned
    archive leaves on a straight, level flight, measured per aircraft over the ZJX hour of 10 Dec 2026 (OA-REG-097).
    Test
    (`a_track_is_stale_only_past_the_larger_of_five_seconds_and_twice_its_sources_interval`): 5 s against 5.001 s at 1 s,
    24 s against 24.001 s at 12 s, 40 s against 40.001 s at 20 s, and a 0.1 s source never below 5 s.
  - **Position uncertainty widens the horizontal loss test (Connor, 12 Dec 2026).** A pair is in horizontal loss within
    9,260 m plus the tracker's 95 percent position radius (r95) of each of the two tracks at the cutoff, taken from the
    tracker's own covariance (`ObservedTrack::r95_mm`, which grows while a track coasts), so an older track has a wider
    berth and a fresh one the fixed value nearly alone. No margin constant is added. A track with no radius (zero) is
    not probed and is counted under its own name (`NotProbed::NoUncertainty`, "no position radius" in the report), never
    treated as exact. The vertical minimum is not widened by it. The radius rides in the sampled trajectory
    (`ProbeTrajectory::r95_mm`); the prefilters are widened by it, each flight's box and each segment's box by that
    flight's radius (`FlightBox::of`, `segments_of`), so they leave out no pair the widened test finds in loss. Tests
    (`a_pair_9500_m_apart_is_clear_with_fresh_tracks_and_in_loss_when_one_has_coasted_30_s`: radii of 61 m fresh and
    281 m after 30 s on the tracker's `H_Q_CV`; `a_flight_with_no_position_radius_is_refused_by_name_and_not_probed_as_if_exact`;
    `the_prefilters_never_leave_out_a_pair_the_widened_probe_finds_in_loss`). The pair functions of `conflict_probe`
    that are given no radius (`probe_active_pair`, `probe_trial_plan`, used by tests) keep the fixed value, and 1,000 ft.
  - **The cost of the airspace query.** A flight's path is tested against each special-use volume its box meets, at every
    sample, and the distance to the nearest edge of the volume was found exactly for every edge at every sample (a scan
    and search of tens of geodesic solutions each): one volume of 128 edges cost 0.67 s for one flight, and a cycle with
    a few flights and the 290 volumes of the ZJX snapshot took up to 49 s. `area_edge_distance_m` now finds the exact
    distance of only the edges whose spherical estimate (within the scale error and the bow bound of the exact value,
    OA-ASP-002) leaves them able to be the nearest; the distance is the same one. A path wholly below a volume's floor
    or above its ceiling is not tested against its geometry (`probe_sua`): every step is certified clear by altitude
    alone, and the result is the same.
    The distance of a sample is then asked only as far as the two tests that read it need: whether it is over the
    length of the step from the sample before, and whether it is over the boundary ambiguity of 0.02 m
    (`area_edge_distance_over_e7`, which answers from the same estimates and bounds and finds the exact distance only for
    a limit between them, once for a sample). In the 12 December 2026 ZJX hour (15:30 to 16:30 UTC, row w2-51) the exact
    distance was 98 per cent of the probe stage (12.9 of the 13.1 s of the volume tests in 480 cycles, 21,530 samples, 600
    microseconds a sample, at the default CPU weight and a load of 15 to 20); with this change the stage's p99 went from
    145 and 155 ms to 11 ms and the report of the hour is the same to the digests and every count. Tests: the probe
    against the old sample loop kept as the reference (`the_probe_gives_the_result_of_solving_the_distance_of_every_sample`:
    600 paths over a box, a ring of 8 and a ring of 40 edges, result, refusal, entry time and samples tested equal) and
    `the_distance_over_a_limit_is_the_exact_distance_compared_with_it`.
  - **A limit above the ground (row w2-51, ours).** A volume's floor on the ground and its unlimited ceiling are known
    bounds, below and above every track. A limit given in feet above the ground is read against the terrain the session
    already holds for the terrain warning, and no other source: when the warning's service is attached, the lowest and
    highest terrain over the volume's box widened by `SUA_BOX_MARGIN_DEG` are taken from the coarse terrain
    (`CoarseTerrain::span`; the highest from the cells, the lowest from a coarser plane, below), and the
    limit is the interval of MSL feet from its feet plus the lowest to its feet plus the highest; a limit in MSL is an
    interval of no width. The path is clear where every sample is below the floor's low end or above the ceiling's high
    end; an entry needs a sample inside the volume at or above the floor's high end and at or below the ceiling's low end;
    a sample inside the volume between the ends is the refusal `AglBandAmbiguous` ("AGL limit, terrain under the volume
    spans X to Y ft"). Where a cell of the box has no terrain (no tile, or nodata) there is no span, the limit is unknown
    and the refusal is `UnknownAltitude` ("AGL limit, no terrain loaded under the volume"); a cell with no terrain is
    never sea level. The lowest terrain is held at a coarser grain than the highest, one value for each 25 by 25 cells
    (0.05 degree, 400 values of 2 bytes, 800 bytes for one degree), the lowest sample touching any of them, taken in the
    same pass; a span takes its low from the coarse cells its widened box touches, so the low can only be the same or
    lower than the lowest of the cells and the interval only widens, which is the safe direction for a limit above the
    ground. A held tile still takes 0.5 MiB for its cells. The lateral reject of a path far from the volume (`path_misses_area`) comes after the schedule and window
    refusals and before the altitude ones: an unknown limit or a track with no altitude only decides between entry and
    clear for a sample near the volume.
  - **The active leg (row w2-51, ours).** The trajectory predictor needs the next fix of the route a flight is flying to
    (an `ActiveRouteCursor`). SFDPS names none, and no recorded or demo path sets one: only a Route-source
    `ActiveCursor` event does, and only tests make it. When the source sent no cursor for a flight, the probe derives
    one from the track against the route the flight holds (`active_leg`, one pure function): the leg holding the point
    of the route nearest the track, by the route conformance's own search (`oa_route_conform::nearest_on_route`) and
    its own lateral limit (read from the session's conformance setup, not a second value), so the probe and conformance
    cannot disagree about the leg. A track conformance would not judge (behind the first point, beyond the last) or
    would call off route (its distance less its own 95 percent radius over the limit) has no leg; the cursor stays
    missing and the probe answers `ActiveLegUnknown`, never a guess. A track nearest a point of the route is on the leg
    that begins there. With the conformance off there is no limit and no derived cursor. A source cursor, when one is
    held, is used as it was. A flight keeps the leg it was given the last cycle, for the same route text, while its
    track is still inside that leg, not past its end, not off route and not nearer another leg by more than 1,000 m
    (`LEG_HOLD_MARGIN_M`, **ours**: a track's position noise is hundreds of metres and the limit kilometres). The held
    legs are rebuilt each cycle from the active flights, so they never exceed one cycle's flights. The cursor carries
    the track's newest source time as its source time and the cycle's cutoff as its availability. Tests (`active_leg`
    and `a_flight_with_no_source_cursor_is_given_the_leg_its_track_is_on_or_none`): a track inside a leg, at a point, off
    route, behind the first point and beyond the last, the margin, past the end of a held leg, and the predictor going on
    only with a derived leg.
- **OA-REG-074** A pair that the probe's prefilters leave out (the cell index, the whole-horizon box test
  and the per-segment box test) is one the full probe would report clear. Skipping a segment inside the
  probe never changes any value the probe reports. Each prefilter's reach is derived from the probe's
  separation with a stated margin; where a larger vertical minimum can apply to a flight's pairs, that flight's boxes
  reach lower by the difference (the higher of a pair answers for it). A flight whose position or trajectory defeats a prefilter (near a
  pole, across the antimeridian, a box too wide for the index, or a trajectory that does not cover the
  horizon) is probed in full.
- **OA-REG-075** An aircraft's first report is drawn at once as a plain dim plus with no data block,
  until the tracker confirms the track.
  - **Display only.** The symbols are not in the track list. With them on or off, every track, conflict
    alert and terrain warning output is the same bytes.
  - **End.** The symbol goes when the aircraft's confirmed track is shown, or 60 s after the report if
    none comes, which is counted. The 60 s is a placeholder, above the 54 s p99 time to a second
    report measured on the 13 November 2026 hour.
  - **Bounds.** The table holds the profile's track capacity. A full table counts the new report and
    drops no other aircraft's symbol.

- **OA-REG-076** With `--input-log`, the session writes every input it consumes to one new file before
  applying it. Each record carries its sequence number, its kind, its length and the SHA-256 of the record
  before it, and the file starts with the format name and the adaptation's SHA-256. A flipped byte, a
  dropped, repeated or reordered record, a log for another adaptation, a record over its 8 MiB bound and the
  first log format are each refused by name at the exact record. The chain does not detect a file cut at a
  record boundary, or a forger who recomputes the digests; the log is not signed.
  - **Several files.** A log can go on in further files, `<log>.000001`, `<log>.000002` and so on, each with its evidence
    beside it. The sequence and the chain run on from one file to the next. A file ends in a record that says the log
    goes on (kind 60, one byte, 1). The next file starts with
    `OAINLOG3`, the adaptation's SHA-256, its number, whether the session is a training session, the sequence of its
    first record and the digest of the record before that one. It is made before the record is written, so where no file
    has a header that names the record, the file could not be made and the old one goes on.
  - **Reading them.** Every reader of a log takes the first file's name and reads all of them as one log: the replay and its
    check, the replay of a stopped log, the spare node and `oa-node-check`. A file whose number, adaptation, mode, sequence or digest is
    not what the file before it gives, a file missing before a later one, and a later file given alone are refused by
    name. A log whose last file is not there is refused as one cut short is. After a crash the next file may be there
    without the record that names it, or may go on from the last whole record of a torn file: both are read on. A log in
    one file is read as before. A restart reads from the file of the state it begins from
    on (OA-REG-109), and one with no state every file, to the last whole record.
  - **From a later file.** A standby that begins from a state (OA-REG-137) reads from that state's file on, checking its header against it. Its
    own log has no file before that one: `<log>.before` says which log has them (OA-REG-156, An earlier part), and every reader asks it for the
    path of a file by its number.
  - **Writing them.** A log that goes on in new files does so behind a cutoff, once a file has held 300 s of the session
    (`FILE_EVERY_NS`) or half of the records or bytes it may hold, whichever is first. The thread that writes the log
    makes the file: under a name of its own with its whole header, synced, then linked to its number, then the folder
    synced, then the record in the old file, synced. The step waits for none of it. The limits of OA-REG-078 (2^24 records and
    2^32 bytes) are those of one file, so the length of a session is not limited by them.
    A session that shows its frames (a console, and a standby's own log) begins a due file only when the cutoff's frame
    has left, so what that cutoff still records is in the old file. Due again with no frame out (after another 300 s, or
    half of what was then left), the file is begun at once.
  - **A next file that cannot be made.** The old file goes on, and from the next cutoff the strip says `INPUT LOG CANNOT START
    ITS NEXT FILE - REPORT TO TECHNICIAN` (kind 24, subject 8, message 841), by a `HostNotice` of class 10 in the log, so that
    a replay says it at the same frame. It is said at the first failed try, hours before the file is full, and until a try succeeds.
    The file is tried again after another 300 s, or at half of what is left. A session that closes right after a failed try
    writes the notice as its last record, so the log it leaves is whole to a replay. The folder has to be on a file system with hard links.
  - **Two engines.** The link fails where the number is taken, so one engine alone goes on from a log. The log of another
    stops there and names the file, and the record that it goes on is not written. A new log is refused where there are later
    files of an earlier one with its name.
  - **Deleting them.** The engine deletes no file of a log. How long they are kept is the operator's policy: at the load of the
    whole NAS 45 days are about 560 GB (145 kB a second).
  - **Tests.** `a_log_in_three_files_replays_as_the_same_log_in_one`, `files_that_do_not_go_together_are_refused_by_name`,
    `what_a_crash_leaves_between_two_files_is_read_on` (`input_log_set_tests.rs`), and `input_log_next_tests.rs`.
- **OA-REG-077** A session rebuilt from its input log alone gives the live session's evidence lines, frame
  state, pixels and alerts, and the audit records where an audit is configured. The state digest covers every
  listed field, and the pixel digest is the one of the drawn frame. A log is replayed under the rule for entry
  records that its session ran under. The log names the rule (input kind 56, one byte, 1 for the rule of
  OA-AUDIT-017 and 018), and one that names none is from before it: an entry with no chain is taken, a lost
  record is neither counted nor drawn, and a command refused before its family saw it leaves no record. An
  expired take of a session that defers its records is an input of its own (kind 55), since the entry record of
  kind 18 queues nothing there. What the session itself does (its start, its end, its terminal, its position) is an input of
  kind 59 with the clock readings and the text of its record (OA-AUDIT-019, OA-AUDIT-020). A rule a program does not know is refused by name. The log of `run` and of the
  console replays with any of their options on together: the records a program writes before its first step (the
  start of the entry chain, the digests of the files, the features turned on) are taken in the order it writes them.
- **OA-REG-078** A failing input log never stops the session or withholds a frame. The log stops where it is, the
  records written so far stay a valid prefix, later inputs are applied and counted as not logged, and the
  controller's strip says so from the next frame. What a stopped log leaves on disk is in "A stopped log" below. What is durable when (the group commit): each record and
  evidence line is handed to one writer thread, which writes it, and at a frame cutoff the sync is handed to it
  too; at most ten seconds of the session wait behind the one being synced; the step does not wait for the disk, so a frame can be shown before its record is on disk, by up to
  the lag the strip shows, and a crash can lose the cutoffs not yet synced, at most ten seconds' worth and the
  one being synced. Only a cutoff that closes a second (a step) counts as one of the ten and in the lag. A flush
  of the entry audit chain's rows (`ChainFlush`, OA-REG-116) is synced and numbered in the same order, so that an
  entry can be held until its flush is on disk, and stands for no second: it neither stops the log nor raises the
  line below. One flush waits at the most (OA-REG-115). The writer publishes the cutoffs and records on disk (the durable watermark). When more
  than two earlier seconds are not yet on disk the strip shows INPUT LOG BEHIND n S, after INPUT LOG STOPPED
  where both apply, and the line clears when one or none is behind. The line is a record of the log (input
  kind 37), written and applied before the step whose frame first shows it and again whenever the lag it
  names changes, so a replay of the log shows it at the same frame as the live run and the evidence digests
  agree; it has its own line in the evidence. A measurement that compares two runs byte for byte keeps the
  sync beside the step, where the line cannot be raised. A `durable` line in a file beside the
  evidence (`<log>.durable`, or `durable.txt` in a rolling log's folder; the evidence itself stays one line to
  a record) gives the records and cutoffs on disk, the cutoffs handed over, the times the line was raised, the largest
  lag, whether it was raised at the end, and the times a hand-over found the channel full or ten seconds
  waiting. A plain log whose sync is beside the step leaves the line too, with nothing behind. Then the log of a paced run (a person at its picture) stops once the step has waited for its share of the
  second, and the step of an unpaced run (a script, a recording, a measurement, a rebuild) waits for room, for no
  longer than the limit of OA-REG-115, which names each program and its side.
  A step that can write the entry audit file (an operator entry in the batch, with the audit configured) waits
  until its own record is on disk before it writes the audit record, so no audit record is durable before its
  input and an audited command is acknowledged only after its record is durable. In a paced run that does not defer
  its entries (no program is one: the device session defers) the wait is no longer than the share of OA-REG-115; past it
  the audit record can reach the disk before its input's, and a ticket says that it is not known to be there. The step does not sync the entry audit chain: it writes the record, with the same bytes and hash links as before, and
  hands the file's sync to the writer, behind the input's own sync. A cutoff that carries an audited request waits
  for that sync before its result is acknowledged. Any other audited input does not wait: the console shows it
  at once as recording, not yet accepted, and as its result only once the sync has run (OA-REG-097 gives the
  wording and the limits), so nothing reads as accepted before its record is on disk. A sync of the audit chain that fails closes the log where it stands. A clean stop drains the
  writer and syncs before the run reports done; a sync that failed is read at the next input and closes the log
  where it stands, as any failed write does. `input_log_recover` recovers a log after a crash without applying
  it: the records up to the last whole, hash-linked one, the bytes cut after them and the chain digest it ends
  at (the durable watermark it recovered to) are written beside the log and the original is not changed. A
  record that is whole, with its hash right and its place in the chain, and that the program cannot read was
  written by a later program and is no torn end: the log is refused, with the record's number and kind, and nothing
  is cut or written. The
  entry audit chain of a crashed session can end in a record cut short. That record was never recorded: a restart
  that goes on with the chain refuses its entry, cuts the chain back to the last whole record
  (`oa_audit_log::shell::cut_torn_tail`), keeps the bytes in `<chain>.torn`, says so on stderr, and marks the loss
  ahead of its next record. A record that is whole and does not verify, damage ahead of the last record, and a chain
  that does not hold the position the log ends at are never cut, and nothing is recorded behind them, so no entry takes
  effect. `resume` writes the chain again from the log, on a new file, and does not go on without one. If no
  thread can be made for the writer, the sync runs beside the step as before (the step then waits for it).
  Measured at 10,000 aircraft on one GitHub runner (run 47027385324) before the group commit: the log added a
  median of 5.8 to 5.9 ms to a frame and at most 95 ms, with a sync of up to 232 ms beside it. Not measured on
  a physical disk.
  - **A stopped log.** A log that stopped, whatever the reason (slow, hung, full, an error), is a part of its
    session, and what the session leaves on disk says so. One line, `input_log_stopped`, gives the records kept, the
    inputs not logged, the last second on disk, the second of the stop and the reason. It is in the manifest of the
    console and of a recorded run, and the session is not marked `COMPLETE`: the marker is `CLOSED_LOG_PARTIAL`,
    which holds the manifest's hash and that line, and says that the session closed and its log is partial. A crash
    leaves the line too: when the stop is first seen it is written to `<log>.stopped` (`stopped.txt` in a rolling
    log's folder) and synced, by a thread that does this alone and is never the log's writer; no step waits for it.
    When it cannot be written, or takes ten seconds, the console's operator journal, which has the line, is queued
    for the journal's writer without waiting for its window to fill; it is on the disk when that writer has come to
    it, and nothing waits for it. A crash before any of these is on the disk can leave no trace of the stop. Its
    count of inputs not logged is `-`, as a killed session leaves nobody to count. A log is not created beside
    another's stop file.
  - **Its replay.** `replay-log`, with and without `--check-evidence`, prints the stop and ends with the time it
    vouches for and that it vouches for nothing after it. It says what is written and concludes nothing. Each
    command the log holds with no outcome has a line, `outcome_not_logged`, and is no error. The entry chain beside
    the log is searched for its position, action, target and time, never for the text of the request, and the line
    says what is there: one record and one refusal, `recorded as n and refused as m`, with the reason; one record
    and no refusal, `recorded as n, no refusal on the chain; whether it took effect is not known`, with why it is
    not (the log had stopped, the session was killed, records were lost); no record; or, where more than one
    command, record or refusal has them, `the chain cannot tell which`, with the numbers. An expired take waits for
    nothing: its record says `EXPIRED`, is of no command that waits, and has no line, whether it is on the chain or
    still queued when the log stops
    (`an_expired_take_whose_record_waits_at_the_stop_is_not_a_command_with_no_outcome`). A command entered in the
    last second the log holds may have had another like it after the log's end, and the line says so. The report
    names the files it looked for beside the log and did not find: the manifest, the journal, the chain and the stop
    file, also of a log given from elsewhere; for a chunk of a rolling log the stop file is the folder's
    `stopped.txt`. A log with no word of a stop whose session did not close is taken for a stopped one when its
    chain has commands of more than 12 cutoffs after its end, which is the most a log that did not stop is behind
    (ten waiting, the one being synced and the one being made). The time between them says nothing, as a recording
    may have a cutoff a minute. A difference the stop does not explain is an error as before.
  - **Tests.** `operator_log_stopped_tests.rs`, `stopped_replay_tests.rs`, `log_stop_tests.rs`,
    `tests/input_log_session.rs` (`a_cli_session_whose_log_fills_publishes_every_frame_and_says_so`),
    `tests/operator_input_log.rs` (`a_console_whose_log_fills_publishes_every_frame_and_says_so`), `tests/os_faults.rs`
    (`a_process_killed_after_its_log_stopped_leaves_the_stop_on_disk_and_the_restart_reads_it`).
- **OA-REG-079** `regional-scale-load --recovery DIR` measures how long a session takes to rebuild itself from
  its input log. It runs the synthetic scale load (no recording, no FAA data) for the warm-up and the measured
  seconds, one logged receipt cutoff per second, with a file-backed input log and its evidence file in the new
  directory DIR, then builds a new runtime and replays the log from the file on disk with the session's own
  replay (`OA-REG-077`); a second replay covers only the log up to the first published frame. It prints the
  session seconds, the records, the log bytes, the live wall time (the cutoffs applied with the log's syncs,
  batch generation left out), the wall time of the replay with its runtime setup and replay times apart, the
  replay speed as session seconds per wall second of that whole replay, the wall time to the first frame, and
  whether every evidence line, frame digests included, equalled the live run's. A mismatch or a log that stops
  exits 1, and the log and its evidence stay in DIR; a match removes them unless `--keep` is given.
  `--recovery-replay LOG` replays a kept log in a fresh process of the same binary, which is the figure for a
  restart; `--recovery` itself replays in the live run's process, because starting a child process needs a
  `seal-allow` that is not added here, and its report says so. Speed is exact integer arithmetic in
  thousandths and prints truncated to milliseconds; a replay of 0 ns prints its speed as unknown with that
  reason. The file was just written, so the operating system's page cache is warm unless the caller drops it.
  No checkpoint is used and no time limit is enforced: the tool reports a number. Recovery is also measured at 5,000 and 10,000 synthetic aircraft, in release tests run
  on GitHub runners. The rebuild in a process of its own, from a log that may still be written, is OA-REG-104.
- **OA-REG-104** The spare node: `regional-scale-load --spare-rebuild LOG [--live] [--lines FILE] [--render]
  [--variant conus|dense]` is a separate program invocation that rebuilds a session from the input log at LOG and
  its evidence file beside it (`LOG.evidence`), to the log's last whole record, with the session's own replay
  (OA-REG-077): the hash chain, the sequence numbers and the adaptation are checked as in any replay. For every
  record it compares the evidence line the replay gives with the line the live session wrote, which for a frame
  holds the frame, pixel, state, open-alert (safety) and entry-chain digests (the state digest is the digest of
  the whole frame, so it covers the terrain warnings the frame carries; the digest of the terrain volume file the
  session was given is printed as well, or `none`). It prints the records applied and verified, the chain digest
  of the evidence lines compared, the last verified frame's digests, the terrain file digest, the wall time from
  the start of the process to the digests matching, and `result match`, and exits 0. Without `--live` the log is
  finished: a torn last record, a record that does not verify, a live evidence file that ends before the log or
  has lines after it (other than the stop marks of a stopped log) are refused. With `--live` the log is one a
  live session is writing: a last record the writer has not finished is cut, as the log's crash recovery
  (`input_log_recover`) cuts it, and the rebuild ends at the record before it, naming the bytes cut; the evidence
  file may be ahead of the log (those lines are counted, not compared) or behind it (the records past its last
  complete line are applied and counted as not verified, with the last verified frame reported). A whole record
  that does not verify (a flipped byte) is a fault in either mode and is never taken for a torn end. The rebuild judges the log's
  first record whole before it applies anything: a training run's log is refused (OA-TRN-007), and with `--live` a first
  record not yet whole is read again for 5 s at most, then refused with nothing rebuilt. Any
  difference ends the rebuild at the first record that differs, prints `spare rebuild MISMATCH:` and the record
  and the digest that differ (`record 3: the state digest of the frame differs`, with both values), or the
  log's fault (`log refused at record N: ...`), on the error stream and exits 1; a log written for another
  adaptation is refused at record 0 by the words `different adaptation` with the log's adaptation digest and the
  session's. `--lines FILE` writes a new file of `record<TAB>evidence line` for every record applied. Limits: the
  evidence file is the live session's own claim, so a rebuild proves the log reproduces what the session wrote and
  not that the session was right; in live mode a flipped byte in a record's length that makes the record look
  longer than the file is read as a torn end and cuts the log there (the evidence lines beyond it are counted as
  ahead of the log, which is the only sign of it); a log that rolls into chunks is not read.
  Two builds, one log: the `two-builds-one-log` job of `.github/workflows/after-land.yml` (every landing and
  nightly, and by dispatch on a branch) builds `regional-scale-load` twice, from this checkout and from a second
  clone at another path into a second target directory, writes one log with the first build (500 synthetic
  aircraft, 10 s of warm-up, 60 s measured, the scope drawn: 70 records) and rebuilds it with each build in a
  process of its own. `.github/scripts/check_two_builds.py` fails unless both reports are matches with 70
  records applied and verified, every record's line is the same in both builds and in the live evidence file, and
  the evidence, frame, pixel, state, alert and entry digests are equal and the pixel digest is not zero; a
  disagreement names the first record and the digest. The drill uses synthetic data only. Measured on the laptop (Intel Core i3-N305, release build, CPU shared with a 72-hour run and two builders, load
  average 12 to 16, SHA extensions, the log's page cache warm because it was just written; not a cold disk), the synthetic CONUS load with the scope drawn, 10 s of warm-up and 60 s measured, one
  logged cutoff a second (70 records), a fresh process each time, process start to the digests matching and the
  process exit: 5,000 aircraft, a 16.9 MB log, 8.12 s (8.16 s wall at exit); 10,000 aircraft, a 33.7 MB log,
  16.76 s and 15.70 s on two runs (16.79 s and 15.74 s at exit), which is 70 session seconds rebuilt in about 4.2 to
  4.5 session seconds per wall second at 10,000. No limit is set; the figures are reported. Not done: the new
  version running live beside the old one and switching only when their outputs agree (row w2-52's title); the
  next step builds on this rebuild and its record-by-record comparison and needs a live pair of processes.
- **OA-REG-080** `regional-scale-load --input-response DIR --hold-efc-warn-s N --hold-max-efc-ahead-s N
  [--period-ms N] [--keep]` measures the time from a command being delivered to the pixels that show it. It runs
  the synthetic scale load (no recording, no FAA data) through the real runtime with the scope drawn, a
  file-backed input log and an entry audit chain in the new directory DIR, unpaced for the warm-up and then one
  receipt cutoff per frame interval of wall time (`--period-ms`, 1000 by default). In each interval one command
  is delivered at an instant drawn from `--seed` inside the interval, the four kinds in turn from a fixed list:
  a query (`HOLDS`), a refused entry (`ACTOR 7`), a display-only entry (`RBL` between an aircraft on the scope and a
  point) and an audited entry (`CA_SUPPRESS` of the second aircraft, which the session records on its audit
  chain whether it accepts or refuses it). Each line is parsed by the console's own parser and applied through
  the same logged inputs the console applies. The clock starts at the delivery instant, not when the session's
  single thread takes the command up, so a command that arrives during the cutoff step counts the rest of the
  step as waiting. It stops when the scope's pixel buffer differs from the buffer before the command, which
  is compared byte by byte; the console row before each command is a row no command shows. A command is
  seen only when all of these hold: the row text is exactly the expected text of its kind (`HOLDS 0`,
  `ACTOR must be 1 or 2`, `RBL SET`, and for the audited entry the line `CA_SUPPRESS` of the two aircraft
  addresses with `REFUSED: no open conflict alert between those tracks`), the pixels changed, and, for the
  display-only entry, the pixels already differed from the baseline right after the tool's own input,
  before the console row was redrawn, so that the tool itself is drawn. The audited entry is refused by the
  session every time on this load, because the two aircraft have no open conflict alert; its figure is for a
  refused entry that is recorded on the audit chain, and the report says so and gives the chain's record
  count. Pixels of the console row are not compared with an independent render: the row is drawn over the
  scope's traffic and furniture, so an expected row would need a second runtime of the same load. A command
  not seen is counted and listed with its reason, the text it got and the text expected, never dropped, and
  the run exits 1; so does a run that measured nothing. The hold
  limits come from the caller (there are no defaults). The report gives per kind the count, the commands not
  seen, and over those seen the median, 95th percentile (nearest rank) and maximum of the whole time, and the
  medians of the part spent waiting and the part spent computing (the parts' medians do not add to the
  whole's), the cutoffs that started late, the median cost of the measurement's own setup, and the
  resolution of the clock (`Instant`, the smallest step seen). It also times, for each command seen, the
  copy of the changed frame into the centre of a 1,920 by 1,080 native frame (the console's own function, which
  clears the frame first) and on into a second buffer of that size, as the display's present call copies it, and
  adds the longest the page flip then waits, one refresh period at 60 Hz (16.666 ms, our assumption: the console
  reads no display mode and no display is attached to a runner, so the flip wait is a bound and not a
  measurement). The screen time of a command is its time to the changed pixels, that copy and that bound; the
  report gives its median, 95th percentile and maximum per kind, beside the median of the copy. Not measured
  here: the key read (it returns when a key arrives, and a pass that has handled a record reads again with no wait
  before presenting), the display driver's own copy into its write-combined buffer (timed here as an ordinary
  memory copy), queued flight entries that wait for the next cutoff, and the console's own profile (12,288 tracks,
  memory written at start). Input response is measured at 5,000 and 10,000 synthetic aircraft by the
  `response-limit` job of `.github/workflows/after-land.yml` (OA-REG-088).

- **OA-REG-088** The screen time of OA-REG-080 has a limit of 250 ms on its 95th percentile, per kind of command, at
  5,000 and 10,000 synthetic aircraft: the `response-limit` job of `.github/workflows/after-land.yml` runs
  `regional-scale-load --input-response` once at each size on a GitHub runner (500 ms between cutoffs, 240
  commands, 60 of each kind), and the `response_limit` input of `.github/workflows/measure.yml` runs it three times
  at each size; the limit was set from those three runs. In either, `.github/scripts/check_response_limit.py` fails the job when, in any run, a command
  was not seen in the pixels, a kind measured nothing, or a kind's screen 95th percentile is over the limit the
  report states. The limit is Avila Labs' own and is not a published figure: no figure for the time from a
  controller's entry to the display showing it is held in this repository. The documents searched are ESASSP
  volumes 1 and 2, the ERAM paper NTRS 20110003565, Lincoln Laboratory report ATC-408, the ASTERIX category
  specifications, FAA JO 7110.65BB and JO 7210.3EE, the EUROCONTROL guidelines 159 to 162, and FAA-HF-STD-010A
  (colour use in air traffic control displays), which states no response or feedback time; FAA-HF-STD-001 is
  not held. The limit is set at 250 ms, a round figure 1.8 times the worst 95th percentile of any kind in the three
  runs at each size (140 ms, at 10,000 aircraft; the runs differed from one another by under 1 %), so that runner
  noise does not fail it. It is a regression guard and says nothing of the facility's own
  requirement, which the facility's response time is to be set against when it gives it.
  The same job runs 1,000 aircraft at 1,920x1,080, and there also times the placing of the data blocks by
  itself for 1,000 aircraft crowded into one part of the screen or onto one point, standing still and moving
  (`crates/oa-reference-display/tests/place_speed.rs`). The median frame of each has a limit of 20 ms, ours as
  well: the slowest took 7.3 ms on a GitHub runner. The placing looks a symbol up in lists while they are short
  and goes over to a table of the whole frame once the listings walked in the pass come to a sixteenth of the
  table's cells, or from the start when the symbols cover a quarter of the frame. The two give the same
  sums, so no block's place depends on which is used.

- **OA-REG-096** A point-out entry is in the input log as its own intent tags (9 to 12, `RequestPointOut`,
  `ApprovePointOut`, `RefusePointOut`, `CancelPointOut`, each with its unit as four bytes) and as a `COMMAND`
  row (`PO_REQUEST`, `PO_APPROVE`, `PO_REFUSE`, `PO_CANCEL`), so a session rebuilt from its log reaches the same
  book, the same results and the same frame digests, and the evidence of a replay matches the live evidence. The
  book is copied with the flight driver at a checkpoint. A session that makes no point-out writes no byte and has no
  digest that it did not have before: the book is not read by the flight table's digest, and the scope marks are
  empty. An open point-out whose scope is not a party to it changes no frame digest.
  Open point-outs are held in the session only, beside the flight table, and are copied with it at a checkpoint. A
  session restarted without replaying its input log has none: they are lost, nothing on the chain says they ended,
  and the controllers re-enter any that are still needed. A session that replays its log reaches the same book.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry POINT-OUT-RESTART). A restart without replay
    loses the open point-outs and leaves their requests on the chain with no end.
  - **Tests.** `tools/oa-regional-session/tests/point_out.rs`, `tools/oa-regional-session/tests/operator_point_out.rs`,
    the codec table in `tools/oa-regional-session/src/input_log_codec_tests.rs` and the COMMAND row test in
    `tools/oa-regional-input/src/input.rs`.

- **OA-REG-089** The operated console draws its scope at the size of the display it runs on, not at a fixed 962x600
  copied into the middle of it. On a KMS display the console opens the display first and draws at the display's own
  size, at most 8,192 pixels a side, and at least 962x600: a display smaller than 962x600 is refused, as before.
  `--scope-size WxH` (962x600 to 8,192 a side) draws a smaller scope, which is centred and the rest of the display
  cleared; a size larger than the display is refused. A display of more than 64 MiB of pixels is still refused by
  the native frame limit. Headless runs (`--script`, `--replay-log`), the tests and the session default stay at 1200x604
  unless `--scope-size` is given, and with no size the frames are the 1200-wide default (OA-REG-102; it was 962 until the strip's safety row was raised from 8 to 10 px, OA-DIF-030). A log written
  at a size replays to the same evidence only at that size, so a replay is given the size its run had.
  - **Layout.** The status rows, the key row, the alert list band and the corner notices are laid out by the display
    library for the frame's width and height. The pictures at 1,920x1,080, 2,048x2,048 and 3,840x2,160 show each
    in its place; the text keeps its pixel size, so it is smaller to the eye on a larger display until a viewing
    profile (`PROFILE`, OA-DSP-133) is set.
  - **Copy.** The copy to the display's buffer is of the scope's size, so it grows with the frame. The screen time of
    OA-REG-080 and its 250 ms limit (OA-REG-088) are measured at a display size with `--input-response ... --size
    WxH`, which draws the scope at the same size as the display. The `response-limit` job and the `response_limit`
    input of `measure.yml` run it at 3,840x2,160 as well as at the default, with one second between cutoffs, since
    a cutoff at that size takes longer than 500 ms and a late one makes every command behind it wait.
  - **Source.** None: no FAA display-size specification is held in this repository. 2,048x2,048 and 3,840x2,160 are
    display classes in common use for air traffic work, used as test sizes and not as specifications.

- **OA-REG-098** A recording that carries radar (OA-REG-065) is run with `--radar-fusion`, and the session's tracks are
  then the radar fusion's (`oa_track::fusion`, the network profile) in place of its ADS-B tracker. `--radar-registration`
  also estimates and applies each radar's registration and is refused without `--radar-fusion`; so is `--radar-fusion`
  on a recording with no radar. With neither option nothing changes: the radar is counted and not tracked (OA-REG-066),
  no frame, digest, log, bundle or memory row of any existing run moves, and the settings keep
  `radar_use COUNTED_NOT_TRACKED`.
  - **Tracks.** An ADS-B report goes to the fusion and an aircraft seen by ADS-B and radar is one track under its
    address. An aircraft seen by radar alone is one track under a radar key (`KEY_RADAR_BASE`, 0x40000000, above every
    address). The session then has no tracker of its own to ask (`Tracks`). The fusion applies the inputs
    of a one-second bucket when the bucket is complete, so each frame advances it to the end of its own second. A report
    that arrives after its second (a radar plot takes 0.3 to 2.5 s) is used at its own time while it is no more than 10
    s old (OA-TRK-088), so the picture is not delayed; a plot timed after its own receipt is refused (counted, not
    applied). The radars-split detector is on, as OA-TRK-431 has it by default; registration is off unless asked
    (hazard-log entry REG-ON-CARD-REGRESSIONS).
  - **Reports lost.** A source is named on the feed lines (`COVERAGE LIMITED - REPORT TO TECHNICIAN`), `ADSB` for the
    ADS-B reports and the site's name for a radar, when of the reports it gave in the last 15 to 30 s at least 5 were
    not used and they are more than 5%, or at least 3 were given and more than half were not used (a slow radar with few
    aircraft). The line stays until 30 s without either condition. A report not used is one lost for a reason that is
    not the aircraft's own: late, over the plots a second or the queue,
    deferred (the pairs or the work a second allows), a second plot of a scan (a radar whose table period is twice its
    real one or more loses half its plots), not used to start a track for want of room, or a radar row whose record's
    time is outside the radar input's window or after its receipt. A plot held as ambiguous, matching no track or
    refused by the geometry is not such a loss,
    and neither is an exact copy, a repeat that gave its track what it says, or a superseded report (OA-TRK-088). For
    the first 30 s after the session's first frame, reports timed before that frame name no source: they were on their
    way when it began. A source is named the same way when at least 5 of
    the reports it gave in that time, and more than half of them, were superseded: what it sends is always passed by
    newer reports (a radar 8 s behind, over aircraft that ADS-B and four other radars see). With 2 to 24 radars of 4.8 s
    and ordinary latency, with ADS-B or without, none is named.
  - **Waiting.** When five advances in a row leave late reports waiting for work (OA-TRK-088), the line `BACKLOG`
    (`COVERAGE LIMITED`) is shown until 30 s after the last such advance. Nothing is omitted yet: the reports are used in
    a later advance, at their own times, while they are inside the 10 s. If they pass it they are lost, and their
    source then has a line of its own.
  - **A radar's clock.** The fusion uses a plot at the time the radar states. A clock slow by a second puts the plots
    ahead of the aircraft by what it flies in a second. With ADS-B the plots then miss the aircraft's track, and from
    about 1 s some aircraft, from 3 s every one, get a second track that raises a conflict alert against the first
    (twelve aircraft at 200 m/s: 1 at 1 s, 6 at 1.5 s, 9 at 2 s, 12 from 3 to 8 s); at 9 s no plot is used. The radar's
    line is `CLOCK MISMATCH - REPORT TO TECHNICIAN`, which means that its clock is slow or its plots come over 3 s late.
    It never changes a plot, a track or an alert.
    - *Positions.* Every 30 s the plots of the last 30 to 60 s are compared with the ADS-B reports of their aircraft,
      up to 11 s apart; an offset of the radar in range or azimuth is fitted beside the time, so it is not taken for a
      clock. While that gives no answer (fewer than 20 plots, or a figure too uncertain), 30 s more are taken in at a
      time, to at most 5 minutes, and the shortest time that answers stands. There are three answers. Slow:
      the plots lie ahead by more than 0.6 s of flight with three standard deviations of the estimate taken off.
      Right: by less than 0.4 s, and less than 0.6 s with them added. Else it cannot tell, and a radar once named
      stays named: only plots that lie right clear it. Those can be plots from before the fault: in the first 5
      minutes after a right clock goes slow, with few aircraft, the line can go and come back while the clock is still
      slow (in a model of the rule, 3 aircraft at 75 m/s and 0.8 s slow: in 19 of 400 runs, for 6 minutes at the
      longest). A right clock is believed for 5 minutes without a new answer.
    - *Second tracks.* The plots of a second track name no aircraft. One counts when a single aircraft with ADS-B is
      within 3 km and 300 ft of it and the aircraft's own track has taken no plot of that radar within one and a half
      of its scans. A plot with no
      altitude never counts.
    - *Age.* Where the positions cannot tell (no ADS-B, too few plots), the radar is named when it gave at least 5
      plots in the last 15 to 30 s and every one came more than 3 s after the time it states, until 30 s after that
      last held. Then a slow clock and a slow link look the same. So they do in the first 30 to 60 s of a radar,
      before enough of its plots have been compared. Where the positions say the clock is right, plots
      that all come late do not name it: they are used at their own times, and the line of lost or superseded reports
      is shown when they come too late.
    - *Delay.* The fault goes on until the radar is named: second tracks, and alerts between them. From 3 s slow that
      is 12 to 30 s. Below 3 s it is 30 to 90 s, longer with fewer than 20 plots a minute. This is the residual risk
      of the hazard-log entry RADAR-CLOCK-NAMING-DELAY (HZ-SURV-TIME-001). A source that is also losing reports has that line instead, and a
      radar that has sent nothing for 15 to 30 s has no clock line: with north markers it is by then shown as lost. If
      it comes back it has the line again until its plots lie right.
    - *A clock put right.* The line goes at the first judgement whose plots show the clock right. Seconds from the
      correction to that, median and longest of 101 runs, for a radar of 4.8 s that was 2.5 s slow, aircraft within
      60 km on courses that change every 5 minutes, and errors of 70 m and 0.08 degree
      (`time_to_clear_figures`; the correction falls on a judgement, so up to 30 s can come on top):

      | aircraft, speed | clock right | clock 0.34 s slow |
      |---|---|---|
      | 12, 60 m/s | 60, 60 | 60, 210 |
      | 12, 75 m/s | 60, 60 | 60, 150 |
      | 12, 100 m/s | 60, 60 | 60, 150 |
      | 12, 200 m/s | 60, 60 | 60, 150 |
      | 3, 60 m/s | 90, 210 | 210, 1110 |
      | 3, 75 m/s | 60, 210 | 180, 660 |
      | 3, 100 m/s | 60, 210 | 120, 360 |
      | 3, 200 m/s | 60, 180 | 60, 210 |

      The line can stay though the clock is right: with fewer than 20 plots to compare in 5 minutes, without ADS-B
      velocities, over aircraft that all fly alike past the radar, or with a clock left 0.4 s slow or more. No entry
      ends it. The technician checks the clock at the radar; the line then goes when enough traffic passes, or with a
      restart of the session, which forgets what it held of every radar.
    - *All radars alike.* When at least two radars, and more than half of those judged, are ahead by the same time to
      within 0.5 s, the reports state times later than their positions: the line is `ADSB` (`CLOCK MISMATCH`). Of three or more
      such radars none has a line of its own. Two can as well be slow by one cause (one time source), so they are named
      beside it, and the technician checks both. A radar that is ahead by more than that has its own.
  - **Limits of the naming.** Without ADS-B a clock less than about 3 s slow is not named, and one radar alone places
    its tracks 200 m ahead for each second. Nor is a clock that is fast by less than the plots' delay (one faster is
    refused as timed after its receipt), or one under 3 s slow over aircraft that all fly alike past the radar, which
    an offset explains as well. A radar whose position in the site table is wrong can look slow, or right when it is
    slow, in traffic that mostly flies one way: its plots are then off along the way the aircraft fly. A source with
    half of its reports superseded or fewer is not named. One radar alone with reports of late times is named itself.
    The session takes no north markers (CAT034) for the clock.
  - **Order of the feed lines.** After the five feeds, what the controller must know first: a radar lost (no data from
    it), a source losing reports (the picture is incomplete), a clock mismatch (positions and second tracks are
    wrong), a backlog, then registration (positions may be offset). Each kind with something to say has one line, and
    lines left over go to the earlier kinds, to name more of them. A
    kind with more than its lines uses the last to count those it does not name (`N RADS` or `+N RAD` lost, with the
    age of the longest lost; `N SRCS` or `+N SRC` losing reports or with a wrong clock; the registration count line
    its radars). Such a line counts one kind only. There are three lines. With four or five kinds the first two have one each and
    the last reads `MORE NOTICES - REPORT TO TECHNICIAN, COUNT N`: N is what the other kinds have to say, a radar, a
    source or a backlog each counted once.
  - **Ledger.** Every report the fusion takes in, ADS-B or plot, ends in exactly one counted disposition (OA-DSP-146):
    `FusionStats` counts, for an ADS-B report, a refusal when offered, a displacement, a closed bucket, a full event
    list and the tracker's own counters, and for a plot a refusal when offered, a displacement, a closed bucket, the
    bucket's cap and the decision made for it. `fusion_adsb_unaccounted` and `fusion_plots_unaccounted` are what
    ended in none of them and are not waiting; in normal running they are 0, and the network tests assert it. The
    drill `fusion_set_apply_drill` (off by default; a run with it off is byte-identical to a run without it) drops
    one report in N where the fusion applies it, counted only by the drill.
  - **Safety nets.** A radar-keyed track goes to conflict alert and to the terrain warning exactly as an address-keyed
    track with the same position, altitude and flags: one mapping from the tracker row to the net's row, whatever the
    key; a test pair for each net runs the same geometry once under an address key and once under a radar key and
    finds the same alert. A radar-keyed track has barometric altitude evidence from the Mode C altitude of its row and the time of the
    newest measurement applied to it, so the terrain warning does not read its altitude age as unknown. Places that
    cannot take a radar key and are not safety nets are named and left out: the callsign evidence, the first-report
    marks and the flight association, which are by address. The console commands that name an address
    (OA-REG-077) refuse a radar key, and the operated console has no radar option, so no run reaches them;
    giving the console radar is a separate row and must first make them take it.
  - **Callsign.** The callsign of an address-keyed track is that of the newest ADS-B report the fusion applied to it,
    read after the advance that applied it, by the rules of a session without radar (OA-REG-085): a report without one
    leaves the one held, and one with another drops it until a later report names one. A report older than what the
    track had been read to in an earlier frame says nothing of the callsign: it neither sets, replaces nor drops one.
    Of several reports of a track in one
    frame the newest that names a callsign is read, and of two of one time the one the fusion took, by its position;
    where the two name different callsigns from one position, neither is read. A plot says no callsign and takes none away. A track whose
    filter the fusion started again (a resynchronisation, or a move it could not have flown until that is confirmed) has
    no callsign from that frame until a report is applied to it, and the first that is applied gives it. In a frame that
    applied more than the fusion's record of it holds (32,768) no callsign held stands. With no ADS-B report the callsign is kept for the
    time a track without one is (60 s), though the radars go on with the track. So a flight plan is matched to its
    aircraft, and a conflict or lost-track line names it, as they are without radar.
  - **Altitude.** The altitude, the reported rate and the assigned level left that are kept for an address-keyed track
    are read after each advance from what the fusion applied to it.
    - *Reports.* An ADS-B report gives its altitude and rate when the track took it and the filter did not refuse the
      altitude. A report older than the one held changes nothing and forgets nothing, unlike in a session without
      radar, where it starts the memory again: a second source that runs behind would hide a level left. When such a
      report is put in its place and the filter, run again from there, refuses a later one it had taken, what that
      later one said still stands until the next report.
    - *Plots.* When the track has applied no ADS-B report, or none gave an altitude, for 5 s, a plot whose altitude the
      filter took gives the track's altitude at the plot's time, with no reported rate, whether or not the plot names
      the aircraft. So an aircraft whose ADS-B positions are refused, or that has none, keeps its terrain warning. The
      altitude of a refused position is not used: it can be another aircraft's.
    - *Forgetting.* A filter started again and a key given to another filter forget what was kept. An address that a
      radar track takes then has what was kept of the radar track, its altitude included. A step back of the
      fusion's clock clears what is kept by address; the fusion refuses the late reports that would make one, so none
      is expected.
    - *Full record.* The record holds 32,768 changes a frame, 40 bytes each, 1,310,720 bytes in all, with radar only.
      What does not fit is counted in `baro_table_full` and what was kept stands, so that no aircraft loses its terrain
      warning for it. A restart can be among it: the level memory and the fast rate of the earlier aircraft then stay,
      and a rate read from the altitudes of the two can be false, for up to 10 s of new reports.
    - *Between reports.* The conflict alert and the terrain warning take a track as coasting when its row says so, by the
      scans of the radars that see it. A track that ADS-B saw at its newest update, or up to 3 expected intervals before
      it, they also take as coasting once that update is more than 3 intervals old, as without radar. The interval is the
      profile's, not the feed's own: 1 s live, so 3 s, and 10 s in the archived-hour profile, so 30 s. A track that only
      radar sees does not coast between scans.
    - *Limits.* A track whose ADS-B comes less often than every 3 intervals coasts between its reports, though nothing is
      wrong with it, and that gives short alerts: the alert of a pair in conflict only with what coasting adds goes 3 s
      after its last cycle in conflict and comes back in a later gap, as the same alert (OA-CA-076), and each return
      starts its sound again. When both aircraft of such a pair are level it is within the limit at once, so its alert is
      in loss now and of warning grade, and it can take one of the eight rows of the list from a caution whose loss is
      still to come.
  - **Sensor profile.** `MSSR_EUROCONTROL_1997`, one for every site, since the site table carries no errors: range
    sigma 70 m and azimuth sigma 0.08 degree (EUROCONTROL 1997 MSSR standard as quoted in NLR-CR-2004-472 section 7.1
    Table 4, the row `oa-sensorsim` cites), Mode C altitude quantum 100 ft (NLR-CR-2004-472 section 3), range
    quantum 1/256 NM (I048/040), scan period from the site table. Published figures per radar class (ASR-9, ASR-11,
    ARSR-4, CARSR) were not available to this work, so there is no per-class split; the next step is a class column in
    the site table and one profile per class when they are cited.
  - **Log and replay.** Two input-log records, tags 34 and 35, appended after the last tag. `RadarSetup` carries the
    SHA-256 of the site table and whether registration is on, once, before the first cutoff, and a replay given
    another table, none, or the other setting refuses it by name. `Radar` carries the rows of one cutoff as the sensor
    sent them (OA-REG-065 form: receipt, SAC, SIC, one CAT048 block of at most 256 bytes), at most 16,384 rows a
    record, and comes before the cutoff that applies them; a replay decodes with the one CAT048 decoder and gives
    the same fusion the same inputs at the same cutoffs, so the evidence of every input is the same. A session with radar
    fusion has no transaction checkpoint and says so.
  - **Reports refused.** An ADS-B report the fusion's queue refuses (an address out of range, or a full queue that
    keeps the older reports) is counted in `measurement_rejections` and as a not-shown aircraft, by the fusion's own
    counters, and does not set the newest measurement seen; a report that takes the place of an older one is queued. A
    site table of more than 544 sites is refused with a text that names the 544.
  - **Memory guard.** The start-time memory check (OA-REG-063) lists the fusion as one table with its owned bytes as the
    reservation, and writes the pages of the tables the shell reserves by capacity alone (the queues, sort and scratch
    buffers, track records, registration history and the tracker's log); the memory rows read the fusion's tracker and
    carry a row for its tables. A session with no radar lists, writes and reads exactly what it did. The fusion's
    per-frame lists (the altitude evidence, the radar rows fed from the file, the registration notices) are reused
    between frames.
  - **Cost.** The fusion shell reserves `fusion_network_owned_bytes` at start, and the registration history of a
    radar only when registration is on, and its reference slots likewise (35.7 MB for two sites with it off and 37.0 MB on;
    67.3 MB for 543 sites off and 432.0 MB on, in the row of `docs/design/FUSION_IN_SESSION.md`). The plots and decisions of
    a bucket lie in one pool shared by the sources, and the per-source lists of association are the eight of a work unit's
    (OA-TRK-421). A second tracker and the output table are separate bounded tables.
    **Limit.** The fusion reserves at most 80 MiB (83,886,080 bytes, binary units like the other memory limits) for 543 sites
    with registration off, the measured 67.3 MB and about 20% headroom, approved by Connor Avila on 8 Dec 2026. The test
    `the_543_site_fusion_reserves_a_bounded_amount_once` fails when it is over, in every CI run of the crate, and
    `the_reserved_limit_check_fails_over_the_limit_and_passes_at_and_under_it` tests the check itself. **Open item.** With
    registration on (432.0 MB) there is no limit yet: the registration history of 10,080 samples per radar is 350 MB of it and
    is not cut, and registration is off by default (OA-TRK-445). A limit comes with the cut of the history.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry FUSION-SESSION-HOLES). The first-report marks
    and the track-start counters of the session are not raised for fused tracks; the bundle (OA-REG-091) and the
    `replay-log` command carry no site table, so a radar log is replayed through the library and not by those
    commands; the console commands that name an address refuse a radar key (the console follow-up is on
    `wip/fusion-console`).
  - **Tests.** `tools/oa-regional-session/src/surveillance/tests/radar_fusion_tests.rs`,
    `tools/oa-regional-session/src/input_log_radar_tests.rs` and `tools/oa-regional-session/tests/radar_session.rs`.
- **OA-REG-100** A session with radar fusion (OA-REG-098) gives every key change of the fusion to all the state it keeps
  by key, before the nets of the frame run. The fusion rekeys a radar-only track to the address of its ADS-B reports
  (`ADOPT_TAKEN`) or ends it into the track of that address (`ADOPT_RETIRED`); each frame, after the fusion has
  advanced, the session reads the fusion's record of these, applies each in order and empties the record, so the
  record cannot fill. A change renames the open conflict alerts (OA-CA-072) and the pair and group suppressions
  that follow them, the open terrain alerts (OA-MSAW-207), the barometric evidence, the callsign evidence, the
  altitude conformance memory, the raised-alert frames, the first-report marks, the ground transitions, the outage
  list, the onset ledger and the account of tracks lost. Where the new key had an entry of its own it stands, but for
  the barometric evidence, where the newer report stands, and the raised-alert frame, where the earlier stands. The
  end of a retired radar track is a track dropped (`tracks_dropped`), and it is not an alerting track dropped,
  because the alert it was in is its address track's from the frame it ends.
  - **Alerts.** An alert open when its aircraft changes key is open in every frame after, once, from its own start;
    the probes (two radar-only aircraft with one code, one named by ADS-B at 62 s; a radar-only aircraft at 600 ft
    named at 25 s) opened a second alert, left the first open for a further 2 and 3 frames and started the
    alert again at the frame of the change. Without radar fusion nothing is read, renamed or added: every output,
    digest and memory row is as it was.
  - **Audit record.** Every change is written to the record of the session (`KeyRename`): the frame it was applied
    before, the time of the fusion's decision, its kind, both keys, the open conflict alerts and terrain alerts it
    carried with the earliest start of each, those joined with an alert of the new key, those between the two
    keys that ended (closed into the alert log and the onset ledger with the reason "same aircraft", OA-CA-072),
    and the suppressions carried and the pair suppressions between the two keys that were ended. It also lists each
    alert carried, joined or ended (`AlertChange`: kind, the pair before and after, the start before and after;
    an ended alert has no pair or start after; a terrain alert has its one key) and each control touched
    (`ControlChange`: id, kind, the alert start before and after, which differ when the alert joined another). A
    change lists at most 8 alerts and 8 controls (`KEY_RENAME_ALERTS_MAX`, `CONTROL_CHANGES_MAX`); more are counted
    in `unlisted` and still applied. The record holds 1,024 changes, reserved when radar is attached and listed as
    `key change record`; a change past it is applied and counted. A frame that applied changes adds the digest of
    those, every field including the lists and the counts of what did not fit, to the state digest of its
    evidence (the digest is tagged `KEYRENAME2`), so a replay that does not reproduce a change differs from the
    live evidence at that frame and the replay check names it; a frame with none is hashed as it was.
  - **Order and bound.** The changes of a frame are applied in the order the fusion made them, each to the state the
    one before left (a radar key that becomes an address that another radar key of the frame also becomes leaves one
    alert per pair, the earlier start standing). The fusion's record holds 32 (`ADOPT_LOG_MAX`); a taking that does
    not fit is refused there and counted, the track keeps its radar key, and it is taken in a later bucket once the
    session has emptied the record (OA-TRK-443): the excess is deferred to the next frame, never lost, and the
    session applies every change it is given.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry FUSION-SESSION-HOLES). The audit record is in
    the session and its frame evidence, not on the entry audit chain; the controller's selection and the console
    tools by address (OA-REG-077) refuse a radar key and are not renamed.
  - **Tests.** `tools/oa-regional-session/src/surveillance/tests/radar_fusion_tests.rs`,
    `tools/oa-regional-session/src/track_counts.rs`, `tools/oa-regional-session/src/ca_onset.rs`,
    `tools/oa-regional-session/src/surveillance/key_rename.rs` and
    `tools/oa-regional-session/src/input_log_radar_tests.rs`.

- **OA-REG-137** The standby: `regional-scale-load --standby LOG DIR [--render] [--variant conus|dense]` is a separate process that
  steps the session of a live engine from the input log at LOG while that engine writes it, and writes a log of its own, `session.oalog`,
  and its audit chains in DIR, which it makes (`standby::follow`). At the end of the live log its own log and evidence file equal the live
  ones byte for byte.
  - **What it applies.** Every whole record, checked as in a replay (OA-REG-077), as soon as the file holds it. It does not wait for the disk to: what a
    process wrote stays with the system when the process dies, and a loss of power takes both. A record not yet whole is waited for. It looks for more every
    2 ms (`TAIL_POLL`).
  - **Its own log** is written behind the step as a live one is, and waits for the disk when it is behind it. That is not recorded (OA-REG-109, The old records): it holds the live log's records and no other.
  - **From a state.** `standby::stand_by_from_state`, which `--standby` calls, begins at the newest file whose state (OA-REG-156) verifies and whose
    place is that file's header: the same file number, first sequence and digest of the record before it, so that a state left by another log of
    the same name is refused. It makes a new runtime, reads the state into it and follows from that file's first record. Its log is still the
    whole log: it writes its own files from that one on, and lists the files before them (OA-REG-156, An earlier part), which stay where they
    are. Its audit chains are copied as far as the state has them, their tails checked against it. A state that cannot be taken, for any reason,
    costs the runtime it was read into: it is said (`refused`, the file number and why, also a state ahead of the log), then the state before it
    is tried, then the log's first record. A session with no state (neighbours, a NAM peer) follows from the
    start and says so once. It says where it began: `from`, the file and the records it did not apply.
  - **From file to file.** Where the live log goes on in a new file (OA-REG-076) the standby goes on in it, and so does its own log. If the live engine could not make the file it stays in
    the old one and the standby reads on there; its own log may then have a file more, and the same records. The end marks are looked for beside the first file.
  - **How it ends.** With the live log: closed by its session, exit 0. A log that stopped (OA-REG-078) ends it with `OUT OF STEP`, since the session goes on
    without a log, and exit 1. So do a stop of its own log and a weather file it could not have. Left by an engine that is gone (OA-REG-138): it reads what is
    left, a last record cut off by the death set aside, and says so. A record that does not verify is refused by its number, and a
    training log as in OA-REG-104.
  - **Limits.** Without a feed it does not take over (OA-REG-139). It must be built as the live session was, with the same profile, since the state
    digest holds the drawing. This program builds the synthetic scale session: a log whose session was given terrain data is followed without it, and nothing says so but
    the evidence files, which then differ. Its log names weather files that are in the live log's store and not in its own. A log that rolls into chunks is not read.
  - **Source.** Ours.
  - **Tests.** `src/standby_tests.rs`, `src/standby_state_tests.rs`.
- **OA-REG-138** One engine to a log. A program that writes an input log that does not roll holds a lock on `<log>.lock`, made before the log, for
  as long as it has the log (`log_lock::hold`), in whichever of its files (OA-REG-076) the log is. The system frees the lock when the process is gone, however it ended, and keeps it while the process only
  hangs. A log whose lock is held is begun by no other program. A copy of a log is the exception to what a free lock says (OA-REG-151).
  - **The standby** (OA-REG-137) tries the lock whenever it is at the end of the live log. A free lock and a log its session did not close mean the engine is gone.
    A standby that is in step to the end and has a feed of its own (OA-REG-139) makes `<log>.successor`, which names its own log. The name is made once: a second standby is refused, at the same time
    or later, and so is a new log under the old one's name. A standby that is not in step leaves the name to one that is, and one
    with no feed says that the engine is gone and that it has none to go on with, and leaves it too.
  - **A restart** (OA-REG-109) takes the lock of the log it restarts from, and takes the successor name as a standby does, once its own log
    holds the whole rebuild. A name already taken refuses it and says which log went on. A name a process died while writing, with no
    end of line, is removed by the next restart, under the lock.
  - **Limits.** The lock holds between programs on one machine. A log with no lock file is not followed. A log that rolls into chunks has no lock, since no standby
    reads one. After an abort, a panic among them, the system writes its core dump first, and the lock is held until it has: 0.9 s and
    1.2 s on the two machines measured, for a process of 93 MB. The core file is kept at that price.
  - **Source.** Ours.
  - **Tests.** `src/standby_tests.rs`, `src/standby_restart_tests.rs`, `src/input_log_resume_tests.rs`, `tests/os_faults.rs`.
- **OA-REG-139** The standby goes on with the session when the live engine is gone, on one machine. `regional-scale-load --standby LOG DIR
  --feed-from UNIX_S` hears the same feed as the live engine, `--serve LOG --feed-from UNIX_S`, and from its first cutoff on it makes the frames the live
  engine would have made: tracks, flags, open alerts and lists equal those of an uninterrupted session at every cutoff (`standby::stand_by`).
  - **From a state.** A standby that began from one (OA-REG-137) goes on as one that followed from the start: the same frames, evidence and log.
  - **When.** The engine is gone (OA-REG-138), or an operator has ordered the switch (`switch` on the standby's input) and then closed the live session (`close` on
    its input). One function decides it (`goes_on`). A session that is closed with no order is over. The session a standby went on with is closed the
    same way. A standby that is not in step never goes on: when the live
    log had stopped (OA-REG-078), an order is answered `SWITCH REFUSED: the standby is not in step`.
    An engine states that its log stopped before it marks the log closed, waiting up to half of what is left of the time for its close, and a
    standby looks for the close first and then for the stop, so it does not take a stopped log for a whole one. Limit: a disk that does not take
    the stop file in that time.
  - **From when it is the one.** As soon as it has made itself the successor (OA-REG-138) it calls `Own::taken`, before its first frame, which can be a second later: a program opens there what
    displays connect to. `--standby` says `taken` and the time.
  - **Its first frame.** The standby ends its rebuild as a restart does (OA-REG-109): the frame has a number past any the live engine showed, and says how long the
    picture was absent.
  - **The cutoffs between.** It holds the newest 20 cutoffs of its feed (`HELD_CUTOFFS`), more seconds than the live log can lack, and steps at once those the log has not.
    A cutoff in the log is not stepped again, whether or not its frame was seen. A live engine does not wait for the record of a cutoff before it shows
    the frame, so one killed in between leaves that cutoff to be stepped again: a display then has it twice, under two numbers, and never not at all. When the feed gave more than it holds before the log had them, as while a late
    standby catches up, it goes on and its report says that the session lacks some.
  - **What it shows first.** Both engines hear the same feed, so the one before cannot have shown a cutoff newer than the newest the feed has given. The standby steps and logs every
    cutoff it holds, in order, but shows none while it holds a newer one (`Own::shown`): its first frame is of the newest cutoff held, and every later one goes out. So a display is given no
    picture older than one it has had, though the log lacked cutoffs that were shown, as on a slow disk (OA-REG-078). The newest cutoff the lost engine showed can come again, under a
    higher number; it is the same picture and does no harm. Limit: when 1 s has passed since `taken` and nothing has gone out (`LONGEST_SILENT`), the next frame goes out though a newer
    cutoff is held, as a long silence is worse than a short step back; a display can then be given a picture older than one it has had. That is a standby about 6 cutoffs behind at
    10,000 aircraft. Limit: a feed that reaches the standby later than it reached the lost engine is not covered.
  - **No sound lost.** A sound given twice is harmless and one never given is not. An engine offers each frame before it logs the next
    cutoff, so a standby knows that every frame before the last logged one was offered, but not one held for the other copy, up to 1.5 s.
    It takes a sound that came due (started or rose) in the 1.5 s before the last cutoff that engine logged, or later, as one no display
    may have had. While its alert is listed
    unacknowledged, it is stated as due, with the start it had, although its pair is diverging by then, in every frame from the take-over
    until 2 s after the first new cutoff; after that the diverging stops it. A restart that goes on with the session does the same. All of
    it follows from the step of the frame number, which is in the log, so a replay states what the run stated.
    Limit: an alert that is closed or acknowledged by then is not sounded, and no display field says that it sounded. Limit: a display
    that takes its first frame from the new engine later than those 2 s is not given such a sound. Limit: a display checked by the
    conformance kit across a switch sees a sound for a diverging pair (OA-DIF-034).
    Tests: `src/aural_events_tests.rs`; `serving_drill.rs` counts the sounds never given and those given twice.
  - **The program's session.** Conflict alert is on the switch drill's preset, in every engine alike. `--feed-clip FILE S` makes a recorded ADS-B clip the feed from its second S, with a
    flight's plan and handoffs, in place of the synthetic load. Limit: an engine reads the clip up to S before it hears it, so one started close to a cutoff it needs can miss it.
  - **The time it takes.** From the last frame of the old engine to the first of the new one at a display, the limit is 5 s. An engine that aborts is the slowest of those that are gone, 3.4 s when each part is at its slowest:
    1.2 s to the free lock while the system writes the core dump (measured, OA-REG-138), up to 1.0 s to the next cutoff, 0.8 s for the two writes that make the standby the one that serves (reasoned, twice
    0.4 s, over the slowest 0.32 s wait for a disk measured), 0.16 s for the first frame (the slowest measured on an hour of the whole NAS, drawn) and 0.2 s for a display to connect again (reasoned). A killed one
    lets go of the lock in 10 ms, which makes 2.2 s.
  - **Entries.** One that took effect stands. One that waited for its record when the engine went is refused once, `the session restarted before the entry was recorded`,
    as after a restart (OA-REG-116). The standby writes the entry chain of the session again beside its own log, and takes over the records the old chain holds and the old log does not
    (`Own::old_chain`), so a record is on both chains or on neither.
  - **The end of a served session** with no console takes into its log what it queued for the entry chain (OA-REG-116), so that a replay of the log gives the
    chain. It waits 2 s at most. Limit: a record that the chain takes after those 2 s and before the close ends is not in the log, and nothing says so. Limit: with
    a disk that takes no record for longer the close waits for its writer as any close does, 10 s, and marks the log stopped, so an ordered switch is not made.
  - **The answers.** The new engine answers for the old one, as a restart from the log does (OA-REG-109). While it follows it keeps what each request of the last 20 s of the
    log came to, and every frame of its first 10 s of engine time carries those results, under the numbers the displays gave their requests, behind its own new ones. What
    does not fit a frame goes in the next. One that still waited is sent as recording until its refusal, then as that. They are output only: no evidence line and no replay reads them.
    A request that changes something and left no effect on the log was refused. A request that only reads (a preview, the hold list, a stack, the sector list, a sector plan,
    the emergency list, a relief briefing) is not answered: a display that had its answer keeps it, and one that had none enters it again.
  - **A log in several files** (OA-REG-076). The standby takes over in whichever file the live log is in, and its own log then goes on in files of its own. The next
    standby reads them all. The lock, the successor and the end marks stay beside the first.
  - **On another machine** the engine that serves shows nothing as accepted that this standby would not have (OA-REG-157).
  - **What the standby says.** The last cutoff it has from the live log: when it has a new one, and at each cutoff its own feed gives, so its silence means that it hangs itself, whatever the live engine does.
  - **Limits.** Where the log does not say for certain what was said of a request, because another entry was settled where its row would stand or the console had no redraw left,
    the answer is a fixed text that says the reason or the text was not kept (messages 900 and 901); the state is still the log's. A selection that left no record of itself, as
    of an aircraft that is not shown, is not answered. A request the old engine refused before it was logged, at a limit, is not answered. No more than 256 requests are kept.
  - **Limits.** A live engine that hangs keeps its lock, and only a supervisor ends it (OA-REG-140). Power and weather watches and the console are not carried by this
    program, which steps the synthetic feed alone. A display finds the standby at the same path (OA-DIF-056) when it connects again (OA-DIF-057). The time from the last frame to the first new one is held under 5 s by the test, for a
    small session on one machine.
  - **Source.** Ours.
  - **Tests.** `src/standby_tests.rs`, `src/standby_entry_tests.rs`, `src/operator_served_tests.rs`, `src/presentation_tests.rs`, `tools/oa-regional-measure/tests/serving_cli.rs`,
    `tools/oa-regional-measure/tests/serving_drill.rs`.
- **OA-REG-140** A supervisor keeps a session served by two engines on one machine: `regional-scale-load --supervise DIR --feed-from UNIX_S` starts one that serves and one that
  stands by (OA-REG-139), and after each switch a new one that stands by for the next. Each engine has its log in a folder of its own, `DIR/<number>`,
  and all offer their frames at the one path of `--displays` (OA-DIF-056).
  - **A switch ordered while the disk takes nothing** is refused and the engine that serves goes on: a call of its log on the disk has run 1 s, and the
    standby logs on the same disk (OA-REG-157).
  - **A session whose engines are gone**, as after a loss of power, is gone on with when the supervisor is started on its folder again
    (OA-REG-109, The program). The first engine serves from the newest log of the succession, in the next folder.
  - **An engine that is gone** needs nothing from it: the standby goes on by the lock (OA-REG-138).
  - **An engine that hangs** keeps its log, so the supervisor ends its process once it has said no frame for 2.5 s (`SILENT`), and the standby goes on. It does so only when the standby is
    in step: the standby has said in the last second that it holds the last cutoff the engine showed. With none in step the engine is left as it is, the supervisor says
    `IS SILENT AND NO STANDBY IS IN STEP - END IT OR WAIT`, and the operator decides.
  - **An ordered switch** (`switch` on its input) is given to the standby first and closes the session only when the standby has said that it has the order. It is refused after 3 s
    when none is in step.
  - **Its own end** ends no engine: the one that serves goes on, and the standby still takes over from one that is gone. An engine writes its lines on a thread of their own, so a supervisor
    that is gone or does not read stops no engine and makes no frame late.
  - **What the display is told** (OA-DIF-042), by a `HostNotice` in the log before the cutoff it holds for, so that a replay shows it at the same frame. Class 6: the supervisor is gone,
    `NO SUPERVISOR - ENGINE HANG NOT COVERED - REPORT TO TECHNICIAN`, until there is one. Class 7: no standby has been in step for 60 s (`UNCOVERED`), or an engine took over with no
    supervisor to start one, `NO STANDBY - ENGINE LOSS ENDS THE PICTURE - REPORT TO TECHNICIAN`, until one is. A session started by hand (`--serve` with no supervisor) has none on purpose: it says
    `SESSION STARTED WITHOUT A STANDBY` once, for 60 s, as the first record before its first cutoff, and never as a fault. A standby started by hand that goes on says both of the others. A takeover clears what the old engine said, as a restart does.
  - **With a seat** (OA-REG-144) the engine judges class 7 itself, under a supervisor or not, and no word of a supervisor says it: there is no standby once for 60 s (`UNCOVERED`) the witness and the
    other engine have not both answered in the last second with the other naming this one and holding the whole log, and there is one from the first cutoff at which that holds again. Started by hand with a seat
    it says `NO SUPERVISOR` as any engine with none does, and not that it was started without a standby.
  - **Two machines.** `--supervise DIR` with `--seat` (OA-REG-144), `--log-link PROGRAM`, `--to-other SOCKET` and `--from-other SOCKET` keeps one engine on its own machine, and two such supervisors keep a
    session (`src/supervisor_pair.rs`). It runs, as processes that go on when it is gone, `oa-log-link` (OA-REG-151): a sender for the log of its engine's life, once that engine serves, and a keeper for the
    other's. Each is started again when it ends, at most each 5 s. Each life of the engine has a new folder, `DIR/<n>`, and copies are in `DIR/copies/<n>`; none is removed.
    - **A new copy folder** for the keeper when the engine has served since the copy began, a standby of the copy ended in failure, the copy says that its engine is gone, or the keeper ended by itself,
      as it does for a log of another life; a standby that still follows the old one is ended, unless the record names its engine.
    - **The seat with no engine.** While the supervisor runs no engine it runs the same program to hold the seat alone (`--hold-seat`, `Chair::open_idle`): first of
      all, and until an engine's program is about to take the seat. It reads no log, never comes to serve, answers the other engine and takes an order, and asks both
      others under no session of theirs, so that the answer carries their record and is never a yes. A standby is started once its copy holds a log, and no restart
      before the gate of OA-REG-144 has ended. What waits is said after 5 s and once a minute: what for, what the witness says, and the line of the order.
    - **What is started**, by the seat's record, with 5 s from one start to the next: with no record and `--begin`, an engine that begins (once); a record that names this engine and says ALONE, a restart
      (OA-REG-109) on the log of the newest life here that has come to serve; else a standby once the copy holds a log. With none after 5 s (`WAITS_FOR_THE_OTHER`) an engine the record names is restarted; started sooner it could get back
      its own yes before a standby had asked, and the picture would wait for the whole rebuild. After a restart that ended `not mine`, a standby. No standby is started on a record that names this engine and
      says ALONE, and with no log to go on with nothing is, and it says that an operator is needed.
    - **The log a restart goes on with.** An engine with a seat leaves the empty mark `<log>.served` beside its own log when it has come to serve,
      after its yes, before its first frame and before any entry is confirmed, at a beginning, a restart and a takeover, with the folder synced; if it
      cannot, it does not serve. The supervisor goes on with the newest life that has the mark, and with none if that one's session was closed: never
      with a log half rebuilt or a standby's.
    - **Ended.** Once it has seen its engine's process end, and only then, it says so to the witness and the other engine (OA-REG-143).
    - **A standby** that has said where it is and then nothing for 10 s is ended, and another started; one that has said `taken` is judged as an
      engine that serves. An engine that has said `stopped` or was told to hand over is ended if it has not ended in 10 s; a refused order undoes it.
    - **A hang**, no cutoff stepped for 2.5 s (a frame that waits for the copy has its line at the step), ends an engine unless its record says that it serves ALONE: that one is left and said, since nothing takes over from it and ending it costs the rebuild.
    - **An order** (`switch`) goes to the engine that serves as `hand over` (OA-REG-144); the other supervisor refuses it and names the engine that serves. `close` closes the session, and the
      supervisor of an engine that ends well without handing over ends too.
    - A supervisor started where an engine still holds the seat's folder starts nothing and ends. Else it removes the sockets of its keeper and sender, so that any left by a supervisor that was
      killed end by themselves (OA-REG-151), and starts its own. It removes the socket again before each start of
      one, since one left behind may take it later (seen once: no standby from then on).
    - **The order past the rule** (`serve past N`, OA-REG-144), for when engine N's machine is off, at the supervisor of the other. It names the other engine
      and is refused with its own number, where the engine serves, with no record, with no log to go on with, and as `Seat::order_past` refuses. Typed once it
      says which log it would go on with, the time that log reaches (what engine N confirmed after it is not here) and how long ago engine N's seat was heard, by an answer or by a question of its own,
      and changes nothing; not before the program that holds the seat has listened for 5 s. The same line within 60 s does it. A standby that follows then
      takes over at the end of what it has. Else an engine is started on the log here whose last whole cutoff is the latest in the session, of the newest life
      that has served and of the copies, read from the last file of each; a copy of a closed or stopped log is not one of them, and a copy gone on with is
      marked as one whose engine is gone. The session's audit chain has a record of the order (OA-AUDIT-019).
    - **A standby that hears nothing of its engine** and would not take the session by itself has its supervisor say so: that engine N has not been heard
      for how many seconds, why nobody takes over (N serves ALONE, the standby is not in step, its machine was started again, or nothing says that N has
      stopped), what the witness says, and the line to type. From 5 s after engine N's seat was last heard, then once a minute, and once when it is
      heard again. Nothing is said where the witness answers, nobody is ALONE and the standby is in step: it takes over by itself.
    - **A new copy folder** after another waits 5 s, then twice as long each time to 10 minutes, and not at all once a standby has come in step; none is begun
      with less than a tenth of the disk free (`stat -f`), which is said once a minute.
    - **Limits.** Two supervisors started on one machine while it has no engine are not kept apart. A supervisor started again between an order and the first
      frame looks for its log as with no order, and the order is typed again.
  - **Limits.** Without a supervisor an engine that hangs is not ended and no new standby is started. The supervisor is not started again by anything here. A session with no standby in step when
    its engine is lost is over, and is restarted from its log (OA-REG-109).
  - **Source.** Ours. The 2.5 s is what the 5 s of a switch leave for a hang.
  - **Tests.** `src/host_faults_tests.rs`, `tools/oa-regional-measure/src/supervisor.rs`, `tools/oa-regional-measure/tests/serving_cli.rs`,
    `tools/oa-regional-measure/src/supervisor_pair.rs`, `src/supervisor_pair/order.rs`, `tools/oa-regional-measure/tests/serving_seat/pair.rs`,
    `tests/serving_seat/order.rs`, `tools/oa-regional-session/src/input_log_newest_tests.rs`, `tools/oa-regional-measure/src/serving_seat.rs`.
- **OA-REG-141** A served session (OA-REG-139) takes the entries and reports of the displays it is shown on, and its standby goes on taking them after a switch.
  - **One path.** An entry is an entry request (`docs/interface/ENTRY_REQUEST.md`) and goes through the console's own entry point: its checks, the sign-in, the input log before anything the
    entry does, the entry audit chain, and the answer under the display's own number in the next frame. Its state is that of the outcome: a command that waits for its record is recording, and a refused one is refused at every step. The sign-in is the engine's, so it is kept over a switch.
  - **One display enters at a time**, since the session has one position and one selection. A display has the entries from its first entry until its connection ends, or until another enters once
    it has sent nothing, no entry and no report, for 5 s (`HOLDER_SILENT`): a display that hangs with its connection up locks no other out, and is refused when it wakes. One that reports each frame keeps them. An entry of another display
    is refused under its number, and is on the audit chain by no position. When the entries pass to another display the position and the selection are cleared.
  - **The selection** lasts from frame to frame while the same flight, with the same track, is at the address, by the checks of a `SELECT`. The feed steps the session each second, so `NEXT` and
    `QUIT` are refused.
  - **Over a switch.** An entry that was on the log of the lost engine was made once, and stands or is refused as in OA-REG-139. One that was not on it was never made. The commands queued for the
    next cutoff, the position, the selection and an armed take are lost. The new engine answers for the requests on the log (OA-REG-139): a display shows one that has no answer as not confirmed
    (`docs/interface/PRESENTATION_FRAME.md`, section 8). It never sends one again, so none is made twice.
  - **A line that is no answer.** A notice of the console, and any result of the console with no request behind it, is sent under entry number 0, never under another request's number.
  - **The program.** `regional-scale-load --serve`, `--standby` and `--supervise` take entries when they have `--displays SOCKET` (OA-DIF-056); `--controllers FILE` asks for a sign-in first, and
    the supervisor gives both to every engine. An engine with `--displays` draws its own picture too, with or without `--render`: the entry path answers by way of it. The session's other files are beside its log. `--feed-fast MS CUTOFFS` gives the first cutoffs of the made-up feed faster, for measurements.
  - **At the close.** What the displays have sent since the last look is not taken: it is not in the log and not in force. Their connection ends with no answer to it, so they show it as not confirmed.
  - **Reports** are taken from the display that has the entries, or from the first that sends one when none has. When that display dies or hangs, the frame after four with no report says
    DISPLAY NOT PRESENTING (OA-DIF-017). A report of another display ends that only when the first is gone.
  - **Limits.** Whether a second display presents is not watched. A session whose live engine took no entries is not gone on with by a standby that does.
  - **Source.** Ours.
  - **Tests.** `src/operator_served_tests.rs`, `tools/oa-regional-measure/tests/serving_entries.rs`.
- **OA-REG-142** An engine that took a session over (OA-REG-139) tells the displays what it lacks of the one before, by a `HostNotice` in its log before its first
  cutoff, as statuses of kind 24 for 60 s beside the one that says how long the picture was absent. Class 8, subject 6: its feed gave cutoffs that neither the old log nor the standby
  holds. Class 9, subject 7: the old audit chain could not be carried on, or it holds records of entries that are not in force, with their count. The operated console, which
  draws its own picture and so has no standby, says `SESSION STARTED WITHOUT A STANDBY` once at its start (class 7, OA-REG-140).
  - **Source.** Ours.
  - **Tests.** `src/host_faults_tests.rs`, `src/standby_tests.rs`.
- **OA-REG-143** The witness of a session served from two machines. `oa-serve-witness run FOLDER` (`tools/oa-serve-witness`), on a third machine, says
  which of the session's two engines, 1 and 2, may serve. It holds one record on its disk: the session, the term, the engine that serves in it, and whether
  that one serves ALONE, which is without asking. An engine asks with the session, its number, its run (another number at each start, never 0), a term,
  and whether it wants ALONE or enrols the witness. The answer is yes or why not, with the record; the first line that fits decides:
  | Case | Answer |
  |---|---|
  | no record, and the question enrols | yes; the question's session, term, engine and ALONE are written |
  | no record | not enrolled |
  | another session | other session |
  | the engine of the record, a lower term | old term |
  | the engine of the record, the same or a higher term | yes; written only when the term or ALONE changes |
  | the other engine, the same or a lower term | old term |
  | the other engine, a term of a later generation | yes; written, ALONE and bound or not (an order, OA-REG-144) |
  | the other engine, a higher term, the record says ALONE | alone, however long ago |
  | the other engine, a higher term, within 1.6 s of the last yes | bound |
  | the other engine, a higher term | yes; written |

  - **A term** is its generation in the high 40 bits and the term within it in the low 24. A session begins in generation 0 and only an order past the
    rule (OA-REG-144) begins a later one. Adding one stays inside the generation: with its low half full there is no next term, and it is not asked for.
    A person is shown the term within the generation, with the time of the order where there was one.
  - **A yes binds** the witness for 1.6 s, counted from the answer: until then it says yes to no other engine. A no changes nothing.
  - **After a start** it says no to the other engine for 1.6 s, since it no longer knows whom it said yes to.
  - **A yes follows the write.** The record is written beside itself, synced, renamed and its folder synced before the yes goes. A write that fails is
    answered as a disk failure and ends the program with status 1; a new start reads what the disk really holds.
  - **Ended.** The supervisor on an engine's machine may say that a run of its engine has ended. It frees the witness at once, but only from a yes to the
    run it names: a late word, after the engine was started again and had a new yes, frees nobody. The record stays, so ALONE still holds. An engine with a
    seat says `run`, its engine number and its run at its start. The word is tried for 2 s (`tell_ended`) and nothing waits for it.
  - **A lost record** means a witness that says no to all until the engine that serves enrols it. **An old record** is never put back, since two engines
    could then serve. A record that cannot be read refuses the start.
  - **A ticket.** On each connection it accepts, the witness first sends its start, another number each time the program starts, and the count of the
    connection, which only goes up. A question or word carries both back. One that carries another, or a question of an engine on an older connection
    than one of that engine already judged, closes the connection without an answer. An engine connects again only after it has given up the
    connection before, and asks nothing before it has its ticket. So a question that was given up is never judged after a newer one, whatever order
    the bytes are read in; without this a late question can undo ALONE, and two serve (found in the model).
  - **The bytes** are 24 from the witness, then 64 to it and 40 back, on `witness.sock` in the folder, at most 8 connections, each closed when it is
    silent for 5 s or says something that is no question.
  - **Limits.** Whoever can open the socket can speak for an engine. It opens no network port; bytes between machines are for the
    gateway of row w5-08.
  - **Model.** `docs/tla/ServingLease.tla` (`tools/check_node_model.sh`). What was searched is under OA-REG-144.
  - **Source.** Ours.
  - **Tests.** `tools/oa-serve-witness/src/rule.rs`, `src/wire.rs`, `src/folder.rs`, `tests/program.rs`.
- **OA-REG-144** Who of the two engines of a session served from two machines may serve its displays (`tools/oa-serve-witness`, `src/seat.rs`, the
  rule, and `src/chair.rs`, which runs it; `regional-scale-load --serve` and `--standby` with `--seat FOLDER,1|2,OTHER_SOCKET,WITNESS_SOCKET`). Each engine keeps the record of OA-REG-143 and asks the other engine and the witness, one question on its way to each.
  - **It serves** while its record names it and either says ALONE or a yes is under 1.5 s old, counted from when it asked, and while it is not waiting
    after a start of its machine (below).
  - **A later generation ends it.** One that hears, in any answer, a record of its session of a later generation that names the other engine takes that
    record and gives up in the same look, ALONE or not; so does one that stands by, which then does not take over. A higher term of its own generation
    is not such a record: an engine that is ALONE can hear one of a yes whose answer never arrived.
  - **The order past the rule**, a person's, when the other engine's machine is off: it writes its own name, ALONE and the first term of a new
    generation, asks no voter, and serves once that is on its disk. The generation is twice the wall time in whole seconds, plus 0 for engine 1 and 1
    for engine 2, or, where that is not above the highest generation heard, the next above it of the engine's own parity: two engines never write the
    same one, and the later order has the later one. It is refused while this engine serves, when the other engine was heard in the last 5 s, by an answer or a question of its own (a machine
    that is on and does not serve is turned off before it is gone past, or the switch is ordered there), on a
    seat with no record, and when this machine's clock is behind the newest thing in the log it would go on with or behind the order of its own record
    (`Chair::order_past`, given by `serve past N` at its supervisor, OA-REG-140).
  - **After a start of its machine** the record was last this engine's own in an earlier one: the file has the machine's `boot_id` in a line `start`,
    and a file without it, or a `boot_id` that cannot be read, counts as another start. Holder or standby, ALONE or not, the engine then serves nothing
    and takes nothing over, and asks only the other engine and only for its own term, or, standing by, for term 1, which takes nothing. The other
    engine's answer with a record of the session ends the wait, and a higher record there that names that engine is taken; the witness's answer does
    not, since it may never have heard of an order, and an answer with no record does not. It answers questions and says its record meanwhile.
  - **It says yes** to the other engine by the table of OA-REG-143, except that an engine its record names refuses only while it serves. A yes ends its
    own lease. A question under its own engine number is refused.
  - **The engine that serves** asks the higher of its own term and the one in the other's answer, or one above that when the answer named another
    holder, within the generation. It asks to be ALONE when its
    record says so, when the other voter has not answered for 1 s, or while it enrols an engine. It enrols only while it serves. A copy of its log
    that has said nothing for 1 s (OA-REG-157) counts as the other engine being silent: the witness is asked for ALONE, and with the witness silent
    as well nobody is, so that the engine holds its frames and says so.
  - **Its disk has to take a write first.** Silence is not enough to ask to be ALONE, of either voter: an engine's own disk that takes nothing quiets
    the copy of its log too, and a record of ALONE written then never returns and keeps the seat. A question is for ALONE only when a trial write of
    a small file in the seat's folder, begun after the silence began, has returned, one question for each write. An engine that serves makes it only
    when such a question is due, outside the seat, waits 100 ms for it and else asks an ordinary question; no second one is begun beside one that has
    not returned. This takes questions away and adds none. It costs ALONE one write later when the standby is lost. A record that already says ALONE,
    the enrolling of an engine and the beginning of a session are not asked for silence and wait for no write.
  - **The standby** asks when it is ready, unbound and its record does not say ALONE, for one above the highest term it knows. It is not ready while
    its log lacks anything the engine that serves has confirmed, a wiped log above all. When a switch to it was
    ordered it asks the engine that serves although bound to it, and that one says no until it serves no more.
  - **A standby's readiness** holds for 2.5 s from when it last said it, which it does at each look at the log it follows: one that hangs while its seat's
    threads go on is not ready and not whole.
  - **A standby on a record that names its own engine** (the seat of an engine that served and was started to stand by) asks nobody until it has said
    yes to the other engine in this run, and is not started at all on such a record that says ALONE, which by itself gives the right to serve. The
    model has no engine whose record is kept while its log is gone; with these two such an engine serves only after a takeover.
  - **It takes a yes** as `Back` in the model: a takeover only within 1.5 s of the asking and while unbound, or by the yes of the engine that served.
  - **The seat.** Its record is on disk before a yes is given or used. It answers on `seat.sock` as the witness does, with the same tickets, and
    asks each of the two others every 250 ms, with 1 s for an answer. A yes holds only while the monotonic clock says under 1.5 s since the
    question and `/proc/uptime`, which counts a sleep, under 1.49 s. Once the right to serve is gone it does not come back in that run, and the
    program is told. One whose record names itself and that is told by a no that the other engine serves in a newer term asks for no term above it.
  - **The programs.** An engine with a seat steps no cutoff, takes no entry, offers no frame and takes no successor's name unless its seat says
    at that moment that it may serve. One that loses the right closes its displays, leaves its log not marked closed, as one that is gone does, says
    `stopped NO YES` and ends with status 3. A standby with a seat does not judge by the live log's lock or successor's name: it goes on when its
    seat says so, and then reads what the file still has. It is in step for its seat when, at the last cutoff the live log gave it, the newest cutoff
    of its own feed was at most 2 cutoffs before that and at most 2 past it, and its own log has not stopped: a standby whose feed is dead is not
    in step. It ends without going on when the live log stopped, or was closed with no switch
    ordered. `switch` to the standby orders it; `close` to the one that serves, after a `switch` to it too, hands the session over, and it answers on
    for 2 s.
  - **The order at one machine.** `hand over` to the engine that serves is refused with its reason (`SWITCH REFUSED`) while it could not hand over:
    it does not serve, either record says ALONE, or the other engine does not answer or is not in step. Else it leaves the empty mark `<log>.ordered`
    beside its log and then closes the session and hands it over. A standby looks whether the log is closed before it looks for the mark, and one that
    finds the mark beside the log it follows is ordered by it, so
    that nobody has to tell the other machine; the log link sends the mark before the log's end mark. An engine with no seat, or one that stands by,
    refuses the word.
  - **A restart** (OA-REG-109) with a seat asks while it rebuilds. Its record names itself: it takes the successor's name and serves by a new yes, or
    at once when the record says ALONE. Its record names the other, or a no says that the other serves in a newer term: it says `not mine` with the
    term and ends with status 3, with no frame. With nobody to ask it waits and says so each second.
  - **A session begins** with an engine started to serve with no record. It makes a session number, asks the witness alone, with enrol, term 1 and
    ALONE, asks again with the same number until it is answered, writes the record of its yes and serves. The other engine is enrolled by its next
    questions. Any no ends the program with the reason. A standby never begins: with no record it only answers.
  - **ALONE ends** only while it has a lease, both others answered in the last 1 s, and the other engine names it in a record of the same generation
    and has the whole log: one that has not taken the record of an order is not in step, so it ends no ALONE and is handed no session. With a copy
    of its log it ends only when the copy also has caught up (OA-REG-157), and a copy silent for 1 s keeps it.
  - **Given up** (OA-REG-157). An engine whose disk takes nothing serves no more for as long as its program runs, asks nobody and answers on: to the
    standby's question it says what an engine that serves no more says. It gives up only when an ordered switch would not be refused.
  - **An ordered switch** writes the next term with the other's name. Not while either engine's record says ALONE, or unless the other answered in the
    last 1 s, names this one in the same generation and has the whole log.
  - **Limits.** What the other engine said of its log may be 1 s old. Between two machines what it lacks is held back by the waits for its copy (OA-REG-157). Whoever can open a socket can
    speak for an engine. A disk that stops after the trial write has returned and before the record of ALONE is written, some milliseconds, still
    holds the seat in that write, and nothing gives up the session. With the standby lost and the disk stopped at once nothing serves: two faults.
    An engine that ends between the witness's write of a new session and its own leaves the witness with a session nobody has:
    the next beginning is refused, and the witness's folder has to be emptied by hand. The wait after a start of the machine costs this: a machine that
    restarts while the other is not there serves only by an order, witness or no witness, ALONE or not, and a standby whose machine restarted takes
    nothing over until it has heard the other engine once. An order given while the other engine runs, cut off, has both serve until they can talk: the
    displays take the higher term, and the one that hears the order gives up. What that one confirmed meanwhile, and what the ordered engine's log
    lacked, is not in the session from then on. Two orders given at two machines whose clocks are apart by more than the time between the orders go by
    the clocks, not by which was given last. A witness's folder that is emptied while the other engine
    serves ALONE lets a second session begin. An engine that is ALONE and ends is not taken over. A machine paused as a
    whole is not seen. A restart without a seat asks nobody and is held only by one folder's lock and
    successor's name: with an engine on another machine every restart is to have its seat.
  - **Model.** `docs/tla/ServingLease.tla` (`tools/check_node_model.sh`): two engines, the witness, the three links and the three records, in
    whole ticks, and up to two orders past the rule, at either engine. The bounds below are counts of ticks, terms, faults and entries, not seconds.
    - **Searched to the end, with no state where two engines serve.** A fault is one link cut, a machine cut off, a machine that stops and
      keeps its record, one that loses its record, or an engine's process that ends; links are mended and what stopped is started again at any time.
      The engine that serves giving its right up, with its disk stuck, is counted as its end.
      - Any two faults, but for the one part named below: a yes serves 2 ticks and binds 3, terms to 4, no entry, one clock at a time may lose a
        tick.
      - Any two faults, but for that part: a yes serves 1 tick and binds 1, terms to 3, one entry, clocks alike. Here also no state where the engine that serves
        lacks a confirmed entry.
      - One fault, any message may wait any time: a yes serves 1 tick and binds 1, terms to 2, no entry, clocks alike.
      - One fault, messages prompt and no question given up for waiting: a yes serves 2 ticks and binds 3, terms to 4, one entry, a clock
        may lose a tick, once from a record of term 1 and once from no record. Also no confirmed entry lacking, and from a record of term 1
        never more than 3 ticks with nobody serving.
    - **A disk that stops.** With `DiskStops` either engine's disk may stop taking writes between any two steps; its record and log stay, it takes
      no step that writes, and it asks to be ALONE for silence only while its disk takes. With one other fault (`ServingLease_Disk`) it was searched
      to the end: never two serve and no confirmed entry is lacking. The search with two other faults (`ServingLease_DiskTwo`, asked by hand) has
      no result yet. That somebody always serves is not asked: with both disks stopped nobody does.
    - **Not searched to the end: two faults, a machine cut off and an engine's end, with the giving up** (part `cut+end` of both searches). Each
      stopped at its limit of 5 h with no state that breaks what it asks: the first after 451,763,354 distinct states, with 38,334,466 still queued,
      at depth 35; the second after 390,177,159, with 13,235,783 queued, at depth 37. The other fourteen parts of each were searched to the end with
      the giving up, those of an engine's end with another fault among them, and so were the searches of one fault and those with orders. The check
      at small bounds that the parts are the whole was not run to the end with the giving up either: it stopped at its time limit after the whole
      search and six of the fifteen parts, with nothing violated.
    - **With orders past the rule**, at small bounds (a yes serves 1 tick and binds 1): three stopped machines and two orders, with an entry, no
      two engines serve and nothing confirmed is lacking but by an order; an order given while the other is cut off and runs, two faults, no entry,
      two serve only until they can talk. Weakened settings that fail: only one that is ALONE waits after a start, the witness's answer ends the wait,
      no record of a later generation is taken, and the generation of an order is one above the highest heard.
    - **How two faults were searched.** In fifteen parts for each of the two, one for each pair of the five kinds, a kind with itself too.
    - **What narrows these searches.** In all but the search with any delay whatever can be done is done before the clock goes on, and an engine asks only
      what would be answered yes when it asks. A question may be given up at any time and come ticks later, but none is given up while another
      may still come, with any delay too; cuts and ends may leave several. An ordered switch is only in the search with any delay.
    - **Not searched.** Three faults, or two with any delay; longer leases, more terms or entries; a beginning with two faults or a question
      given up; a pause between the look at the clock and the sending of a frame; an old copy of a record put back; a second session; a wrong
      engine; clocks that are apart; a third order. The model is of the rule, not of the code.
  - **Measured, two machines each in a network of its own** (`measure.yml`, `view_ranges=pair-drill`, run 52064744499 on `267c78d`):
    machine 1, machine 2, the witness and the displays in four network namespaces on one runner, with a cable of its own between each two
    that talk; the real recorded hour, a picture of up to 1,125,237 bytes and 7,315 aircraft once a second, an entry each second, one
    display on both engines. A gap is from the last picture the display took of the old engine to the first of the new, in ms as least,
    middle and worst. The machine that serves lost whole, 25 times: 1857, 2528, 2858. Its engine hangs, 15: 1887, 2340, 2762; aborts, 15:
    1257, 2004, 2584. It is cut off from the other and the witness and not from the display, 15: 1862, 2365, 2922. An ordered switch, 25:
    990, 1602, 2161. From the second line of `serve past` to the first picture, 5: 277, 780, 868. A cable between the machines, or from a
    machine to the witness, cut alone, and the witness lost, 10 each: no switch, and no gap over 1959. With the cables between the machines
    and to the witness at 40 ms, 20 ms of jitter and 1 % of packets lost, 10 ordered switches and 10 losses: 2041 to 3114 and 1854 to 3260.
    In all of these no accepted entry was lacking from the log of the engine that served after it, two engines never served at once, no picture's alerts
    differed from those of a run nobody interrupts, and there was no switch where none was due.
  - **What a display needs of its cable.** With that picture, about 9 Mbit/s, one display, 1 ms and nothing lost: at 10, 20, 50 and
    100 Mbit/s the display took every one of the 300 pictures of 5 minutes. 10 was the least tried; a picture then takes about 0.9 s of
    the 2 s after which it is refused (OA-DIF-065). **A display over a cable of 40 ms, 20 ms of jitter and 1 % lost is not served**: with
    all cables so, the engines switched in time and the display went without a picture for up to 95 s in four jobs of ten, and took none
    of the new engine's for as long as was waited, 30 minutes or 180 s, in the other six (runs 52043930380 and 52048207095). It says that
    its picture is not updating; it shows no old one as new. The drill's `slow-display` jobs go on reporting this as a figure: in run 52064744499, of 8 switches 5 were
    seen within 2.8 to 6.3 s, 2 gave no picture in 180 s and 1 gave one after the display had had none for 23 minutes.
  - **Limits of what was measured.** The four networks are on one machine with one clock: clocks that run apart, a machine asleep, a
    pulled plug and a disk that loses its last write are not tried. No session in which a gap had to hold was older than 15 minutes. A new copy fetches the newest
    state of the log, 19 MB at 7,300 aircraft, and the log since that state's file, up to 300 s of it at 146 kB a second; before the
    first state, at 300 s, the whole log. Until it has them there is no standby. Over a cable of 40 ms, 20 ms of
    jitter and 1 % lost that took up to 100 s in a session a few minutes old, and, with the display's cables slow too, 215, 784 and
    1,103 s in one of 4 to 40 minutes: such a cable carries little more than the log grows by.
  - **Source.** Ours.
  - **The same machines as guests** (`measure.yml`, `view_ranges=vm-drill`): machine 1, machine 2 and the witness each with a
    kernel, a clock and a disk image of its own, the display and the judge on the host. A runner carries them (run 52449651784 on
    `9dcd614`, 4 processors and 16 GB): with 2 processors and 2 GB for each machine that serves and 1 and 256 MB for the witness (1 GB in the drill, whose initramfs holds the test program),
    the recorded hour steps at 85.9 to 85.6 ms p50 and 93.6 to 114.6 ms p99 (89.0 to 97.8 ms in network namespaces of the same
    runner), a frame is served 139 to 151 ms after its second at p50 and p99 and 186 ms at worst, a write and sync of 200 KiB takes
    2 ms in the mean (8 ms in namespaces), and the host keeps 12.4 GB free. The three images are files on one disk of the runner.
  - **The drill on the guests** (run 52567917360 on `2e753ed`, the recorded hour): 115 switches, of them 30 ordered and 10 with one clock 200 ppm
    fast, 15 by an engine killed, 25 by a guest cut off its power, 15 by a link cut, 10 by a disk that takes nothing and 10 by a guest paused 10 s.
    The longest time without a frame was 4.7 s (the disk), 3.0 s (guest off, link cut), 2.7 s (paused), 2.3 s (engine killed) and 1.9 s (ordered).
    Of 3,308 accepted entries none was lost, two engines never served, no frame had other alerts than the run nobody interrupts, and no alert
    still listed was left without its sound. Eight cuts of one cable brought no switch. A new engine on two machines has the log from the state
    it began at; the files before are on the other's disk. It is a standby again only when it has replayed from that state.
  - **An engine killed** as it writes a cutoff can leave the standby with a second the display never had: the record reached it and the
    picture did not reach the display. It does not send that picture, which the display may have had, so the next cutoff's is its first: 2.0
    to 2.1 s without a frame in place of about 1.0 s (3 of 15 switches in run 52578514982).
  - **A stopped disk** has given no time without a frame over 5 s in 60 switches with the engine giving up after 2 s (runs 52560471205,
    52563597395 and 52567917360; longest 4.7 s), and **the rules do not hold it under 5 s**. From the last picture to the first call of the
    log that does not return, at most 2 s (1 s to the stop and 1 s to the next write). Then 2 s and one look of 20 ms until the engine gives
    up, which came before its supervisor's kill every time. Then the witness's record and the standby's, which no rule bounds (0.47 s at most
    measured). Then the cutoffs that have passed are stepped and kept back while a newer one is held, for at most 1 s and one step (0.37 s at
    most measured), and the display takes the picture. The sum of the longest of each, the way to the display aside, is 5.9 s.
  - **Tests.** `tools/oa-serve-witness/src/seat.rs`, `src/rule.rs`, `src/folder.rs`, `src/chair.rs`, `tests/seat_world.rs`, `tests/chair.rs`,
    `tools/oa-regional-session/src/standby_tests.rs`, `tools/oa-regional-measure/tests/serving_seat.rs`,
    `tools/oa-regional-measure/tests/serving_seat/drill.rs` (`the_pair_drill`, run by `measure.yml`) and `guest.rs` beside it.
- **OA-REG-146** While the flight table or its key ledger is full and a flight has been refused for want of room in the
  last 10 minutes, the strip says `FLIGHT TABLE FULL <n> FLIGHTS NOT TAKEN - NO FLIGHT DATA FOR THEM - REPORT TO TECHNICIAN`,
  a capacity status (subject 4). `<n>` is the number of different flight keys refused in those 10 minutes, up to 1,024;
  past that the strip says `OVER 1024`.
  - **What is refused.** The message: a plan of a flight the table has no place for, or a message of a flight key the
    ledger has no place for (OA-REG-018). It is set aside and nothing of it is kept.
  - **The aircraft** is still tracked, drawn and in conflict alert. It has no flight data: no owner, no assigned altitude,
    no handoff and no conflict probe.
  - **When it goes.** 10 minutes after the last refusal, or with the first cutoff at whose end both the table and the
    ledger have room, since it would then say a thing that is not so. A flight's place is counted as free once a message
    that names a flight has freed it, which is the next one after the flight ends. A refused flight that is taken after
    all leaves the count.
  - **Limits.** With room again the notice goes although a flight refused before has no flight data until a source sends
    its plan again. The count is of the session's message path: a flight plan from a neighbouring centre that is refused
    there is answered to that centre and not counted here. A message with no flight key is not counted.
  - **Source.** Ours.
  - **Hazard.** HZ-FLIGHTDATA-001.
  - **Tests.** `runtime/flight_refusals_tests.rs`.
- **OA-REG-150** The tracker's whole state is written as bytes and read back as a tracker that does in every later
  call what the written one does, to the last bit. It is the first part of a session state that will spare a restart
  the replay of the whole log.
  - **Written.** Every counter, column, filter, stored measurement, rollback snapshot, the log of ended tracks, the clock
    decision and the pools of the sources, floats by their bits, each column with its length, the two stacks of free
    places in their order (`oa-track-core`, `tracker_encode`). Every type is taken apart with no `..`, so a new field
    does not compile until it is written or named as not written.
  - **Not written.** The configuration, which the reader is given. The key index and the list of confirmed slots, which
    are rebuilt from the keys and the slot states.
  - **Refused**, by field name: a length that is not the one the configuration's table or the highest slot used gives,
    a slot in use at or past that slot, an unknown slot state, a ring place outside the ring, a pool entry never issued,
    a free place that is in use, and bytes that end inside a field.
  - **Caller.** `regional-scale-load --recovery` writes the tracker of the run after its last cutoff, reads it back and
    writes it again, and reports `tracker_state_bytes`, `tracker_encode_ms` and `tracker_decode_ms`. Two encodings
    that differ are a mismatch and exit 1.
  - **Limits.** The bytes carry no version, configuration or digest, so a reader given another configuration with the
    same table sizes would take them; the whole state (OA-REG-156), in which a standby and a restart read them, checks
    that. A field whose value the tables do not bound (a time, a
    count, a filter's number) is taken as written. A NaN is written as the one NaN core code writes, so its sign and
    payload, which differ between machines and which no core code may read, are not kept.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `crates/oa-track-core/src/tracker/state_tests.rs`, `crates/oa-field-codec/src/lib.rs`,
    `tools/oa-regional-session/src/scale_recovery_tests.rs`.
- **OA-REG-151** The log of a session served from two machines, over a link. `oa-log-link` (`tools/oa-log-link`, whose README gives the commands) keeps a
  copy of the live session's files on the other machine, and a standby there follows the copy as it follows a live log (OA-REG-137). The engine and the
  standby's session are not changed, and no engine depends on either program.
  - **What is sent.** The log with its numbered files, the evidence beside each and the audit chains (`entry-audit.log`, and `quarantine.audit` where there is one), which only grow and are sent from the byte the
    copy has; the end marks `.durable`, `.stopped`, `.successor` and `.panic`, the mark `.ordered` of a switch (OA-REG-144) and the weather files, which are made whole and get their names by a rename.
    Nothing else is sent, and not the mark `.served` of an engine's own machine; a file of neither kind is said once. A file on the wire is named by its name alone, never a path.
  - **One life.** With its first message the sender says which folder it sends: its number on the disk and when it was made. A copy that has a file that grows or a state takes no other folder's, however
    alike the name and the bytes, and its keeper ends. A folder put back from a backup is another folder, so its sender is refused and the next copy is new. A keeper or a sender
    whose socket is no longer its own, removed or another's, ends.
  - **What a copy begins with.** To a copy with no file of the log the sender gives the newest complete state of the log (OA-REG-156), the list of the
    files before that state's file (`<log>.before`: the sender's own list, with its own files up to there added) and then the log's files from
    that number on, with their evidence; the chains whole and the weather files as ever. With no state yet the copy begins at the first file. A log
    that began from a state is found by its list, and begins at the state it began from until it has a newer one; until a state of it can be read
    the sender says so and tries again. The state and the list are whole and on the copy's disk before the first file of the log has its name, so
    a standby finds either no log or one it can begin from.
  - **The count.** The two numbers are places in the sender's log (OA-REG-157). With the first file the sender says how many bytes its own files
    before it have, the keeper keeps that with its `.copy` mark, and counts them as had once it has a file of the log.
  - **Later states** are sent as they are made, one piece when no byte of the log waits, so that a standby started again on the copy begins near
    the end. A state cut off by the link is sent again from its start, and has no name until it is whole. A state made while another is on its
    way is passed over, and none is sent once the engine is gone. A state goes in pieces of 4 KiB, the keeper says when it has taken each,
    and the sender has at once only as many on their way as are answered within 20 ms of the fastest, so that a byte of the log waits in the
    link behind a piece or two, however slow the link is.
  - **Order.** A mark comes only after every byte that was in the growing files when it was seen; the chain and the weather files come before the bytes of
    the log that name them. The header of a numbered file comes before the record of the file before it that says the log goes on (OA-REG-076),
    and its records only after all of that file.
  - **Going on.** The keeper gives each growing file's length and the SHA-256 of its last 64 KiB. Where the sender's file differs there or is shorter, the
    sender names it and ends, and nothing of the copy is changed.
  - **Answers.** Four times a second, and when asked, the keeper says how many bytes of the log, of all its files, it has and how many are on its
    disk. Asked, it says at once what it has, before the disk has it, and again after its syncs; asks that came together are one round of syncs. The
    sender asks once a second, when whoever listens writes to it and, when somebody listens, after it has sent bytes of the log or the chain, and the sender says it to whoever listens beside its socket each time, so that silence there is silence of the keeper or the link. An
    engine with `--other-copy` waits on them (OA-REG-157). After one sync of a file or a folder of the copy that failed, the keeper says no number more, takes nothing more,
    makes no `.gone` and ends: the system reports a write that failed once, so a later sync would succeed for bytes that are not on the disk.
  - **Who takes over.** The keeper marks the folder's log as a copy, `<log>.copy`, before it makes and takes its lock. In a log so marked the engine is
    gone only when the lock is free and `<log>.gone` is there (`log_lock`). The keeper makes that mark only when the sender has found the live log's lock
    free and every byte written before that is on the keeper's disk, and then lets the lock go. A cut link, silence and the death of the sender or the
    keeper make no mark, so nobody takes over by any of them. With the mark made the keeper writes no byte more, and one started on a copy with it takes
    nothing and changes nothing; a keeper is refused a folder whose log is not a copy. A log with no `.copy` mark is followed as before.
  - **Bounds.** A message's body is at most 66,048 bytes and a longer one is refused before it is read; a file made whole is at most 8 MiB and a state 256 MiB; a keeper
    takes one sender at a time.
  - **Limits.** A copy is not the live log until `.gone` is there, and a standby of it waits as long as the link is down, so the loss of the live machine
    or of its link gives no takeover: that is for the seats and the witness (OA-REG-144), by which a standby of a copy does not look at `.gone`. A standby on the live machine that holds the lock
    keeps the sender from finding it free. A weather file the live store removes stays in the copy. A file of the log is not made in the copy while it is
    empty. The files before the one a copy begins at are not sent, at the start or later: the whole record is then on the two machines' disks
    together and not on each, and a reader that needs one of them says where it is (OA-REG-156). The list names folders of the sender's machine.
    A piece of a state already in the link's buffers is ahead of the log bytes written after it. A release from quarantine is made by a
    batch run that names the path of its chain, and a served session makes none; the chain is sent, and a standby finds it, only where that path
    is `quarantine.audit` beside the log. The programs open no network port; bytes between machines are for the gateway of row w5-08.
    A session has one standby: with one on each machine the sender can find the lock free in the moment before the local one takes it, and then both go
    on, which the witness is to prevent. A keeper started again after a failed sync does not know of it, and its copy is to be given up.
  - **Source.** Ours.
  - **Tests.** `tools/oa-log-link/tests/link.rs`.
- **OA-REG-152** The flight data of a session (flights, point-outs, beacon codes, routes) is written as bytes and read back
  into a session that gives, at every later cutoff, the same flight rows, refusals and counts as the one it was written
  from, and writes the same bytes. It is a part of the session state (OA-REG-150 is the tracker's).
  - **Written.** The flight table with its free stack in order, clock, counts and logs; the open point-outs; what the code
    bank has issued, in order, with its cursor and counts; the driver's counts, last receipt time, list of flights
    waiting for a code and reclaim mark; the route store with the points in use of each route, a point resolved from the
    model as the store holds it; the counts of the NAS route texts; the known flight keys, the flights a full
    table did not take with when each was last refused, the display generation, the frame number, the stale offer and
    the flight the ownership line follows. Every type is taken apart with no `..`.
  - **Written of controller entries.** Who is signed in at each position, the reliefs offered and the position's own
    scope settings; in a session that defers its entry records, the entries that wait, the records queued for the chain,
    the tickets, the notices, the losses counted, what has not yet been shown and the commands refused after their
    record; the operator's selection, queue, undo record and pending take; the rows an entry is checked against (the
    last frame's controller views and observed tracks); the counts of records lost and acknowledged; the automation
    mode; the profile a sign-in or view command changed; the clock readings for the next entry record. The reader's
    run has the same controller registry and has deferred its entries as the writer's had, so that a waiting entry is
    answered once.
  - **Written of holds and sectors.** The table of holds with its version and counts, the flight each hold's number
    stands for, and the watch of each time to its fix; the sector assignments and the ones before, their version and
    counts, the handoffs remembered and the position the console is. The reader's run has given the same hold limits
    and the same sector config, or neither.
  - **Written of the rest.** The quarantine queue with its counts, the rows set aside and their strip line, the refusals
    over a full receipt group, the probe's unevaluated pairs, the phase totals and the last cutoff's audit counts, what
    the log and the host said, the console text, the session's mode and whether it failed, and the leg the probe gave
    each flight. The reader's run has chosen the same mode.
  - **Not written.** What the run gives again: the configuration, the adaptation, the codes the bank's file allows, the
    route names and variations of the adaptation. The three indexes of the flight table are rebuilt from the flights,
    and the table must pass its own audit.
  - **Refused at writing**, by name, with nothing written: a session with neighbours (or an entry to a neighbour that
    waits), or anything received from a NAM peer. They are not written yet.
  - **Refused at reading**, by field name: a configuration, centre, code bank or adaptation snapshot that is not the
    reader's, a count over its table, a slot twice on the free stack, two flights with one key, a table that fails its
    audit, a code held twice or not in the bank, a registry that is not the reader's, a holder the registry does not
    name or who holds two positions, waiting entries out of ticket order, holds or sectors where the reader has none
    or the reverse, other hold limits or another sector config, holds or their numbers out of order, a sector held by
    a position not in the config, another mode, a quarantine ring or event that does not fit, more rows set aside or
    a longer console text than the session keeps, more probe legs than it probes flights, a table or outbox over its bound, and bytes
    that end inside a field.
  - **Caller.** `regional-scale-load --recovery` writes the flight data of the run after its last cutoff, reads it into
    a new runtime and writes it again, and reports `flight_state_bytes` and `flight_state_ms`. Two encodings that differ
    are a mismatch and exit 1.
  - **Limits.** The bytes carry no version or digest of their own: the whole state (OA-REG-156), in which a standby and
    a restart read them, checks both. A NAM peer session that has been configured and has
    received nothing is not seen by this writer, which reads the runtime alone. The entry chain's position and digest
    are not in the bytes: the file that holds them has to carry them, and the reader's chain has to be at them. The
    scope's brightness, range and profile are the surveillance's and are not set by these bytes. The joins of the last
    frame are not in them, so a tag entry or an emergency mark made after reading and before the first cutoff sees
    none; nor is the last probe's list of special use volumes, which the next cycle makes. The quarantine queue's
    release chain is the file's to carry, as the entry chain is.
  - **Not written yet.** These bytes are not the whole session. Surveillance and the alerts are parts of their own
    (OA-REG-150, OA-REG-153, OA-REG-155), as is the presentation (OA-REG-154).
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `crates/oa-flight/src/state_tests.rs`, `tools/oa-regional-session/src/runtime/state_tests.rs`,
    `src/runtime/entry_state_tests.rs`, `src/entry_pending/state_tests.rs`,
    `crates/oa-relief/src/core/signin/state_tests.rs`, `crates/oa-display/src/core/interaction/state_tests.rs`,
    `src/runtime/plan_state_tests.rs`, `crates/oa-hold/src/table/state_tests.rs`,
    `crates/oa-sector-plan/src/table/state_tests.rs`, `src/runtime/other_state_tests.rs`,
    `crates/oa-quarantine/src/state_tests.rs`, `src/scale_recovery_tests.rs`.
- **OA-REG-153** The state of the alert nets is read back as nets that raise in every later cycle the
  alerts, events and counts the written ones raise. It is the second part of a session state.
  - **Written.** Conflict alert: its open alerts, the altitudes of the last cycle, the times of the last two cycles, the
    totals, the rows counted lost, where the rotation and the next scan start, the untracked list, and its logs of
    finished alerts and of altitude losses (`oa-ca`, `ca_encode`). The nets' state table with what it holds standing
    (`oa-net-state`, `state_table_encode`). The inhibition table: inhibitions, controls, per-track and whole-function
    inhibitions, emergency acknowledgments, volumes, both logs and the counters (`inhibit_table_encode`). The controls
    that ended and are still held, with any end not yet on the audit chain and the two audit counts. The marked
    emergencies with what was stated of them and what their lines say, and the voice passes due. The level bust memory:
    each track's altitude conformance, when each alert was raised and the two counts. Route conformance: each track's
    memory, the strip's lines, the counts and the notes of the first alerts raised. Terrain warning: its open alerts,
    the time and count of its cycles, whether it has failed, its totals, the input counted lost and the two overflow
    counts. The final monitor: each pair's clocks, the alerts of its last due evaluation and its standing loss. The mode
    C intruder alert: the pairs in alert in the last frame and the run's totals. Wake cues:
    the pairs with a cue and the pairs past the gate on the last scan, the alerts in force, the alert log and the
    records it had no room for. Whether each of these four or route conformance is on is part of the run's
    configuration. Floats by their bits.
  - **Not written.** The configuration and what is derived from it, which the reader is given, and the tables one cycle
    fills again before it reads them. Slots past the number an ended control record holds.
  - **Refused**, by field name: bytes that do not fit the tables or the nets the reader's session has.
  - **Caller.** `regional-scale-load --recovery` writes each part of the run after its last cutoff, reads it back and
    writes it again, and reports a `<part>_state_bytes` line for each part
    and `alert_state_ms`. Parts that differ are a mismatch and exit 1.
  - **Limits.** As OA-REG-150: the bytes carry no version, configuration or digest, which the whole state checks. Times, counts and addresses are taken as written, and the order of the open alerts is not
    checked.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `crates/oa-ca/src/bytes_tests.rs`, `crates/oa-net-state/src/net/bytes.rs`,
    `crates/oa-net-state/src/inhibit/table_tests.rs`, `tools/oa-regional-session/src/scale_recovery_tests.rs`,
    `tools/oa-regional-session/src/surveillance/alert_state/ended_tests.rs`,
    `tools/oa-regional-session/src/emergency_marks_tests.rs`,
    `tools/oa-regional-session/src/surveillance/tests/radar_fusion_tests/altitude_tests.rs`,
    `tools/oa-regional-session/src/route_conform/bytes_tests.rs`, `crates/oa-msaw/tests/bytes.rs`,
    `tools/oa-regional-session/src/msaw_bridge/state_tests.rs`,
    `tools/oa-regional-session/src/final_monitor/bytes_tests.rs`, `tools/oa-regional-session/src/mci_session_tests.rs`,
    `tools/oa-regional-session/src/wake_session/bytes_tests.rs`, `tools/oa-regional-session/src/runtime/alert_state_tests.rs`.
- **OA-REG-154** What the session holds of its presentation is written as bytes and read back into a session of the
  same profile, which then makes the frames the written one makes. A state without it would begin every standing alert
  again and sound it again.
  - **Written.** When each alert began, what is sounding, the reports expected of the display with the ring of frames
    sent and its counts, the entry results waiting for a frame and those still said again, the answers of the engine before that are still
    shown, the display numbers of entries in their ring, the last entry published, what the overlays were published
    from, the counts of reports and of cut texts, the bytes of the last frame, and whether that frame showed no tracks. The frame is read back from its bytes: a redraw and a
    display's report read it between two cutoffs (`tools/oa-regional-session/src/presentation_state.rs`,
    `presentation_state_encode`). Every type is taken apart with no `..`.
  - **Not written.** The build and adaptation digests and the message table, which a new presentation fills; the
    tables of one frame, each emptied or filled before it is read; and the targets and block policies the engine
    publishes for a frame, which each update fills before the frame is assembled.
  - **Bounds.** The last frame, the alert starts and the sounds grow past the room first reserved for them as a
    session gets busy, and a reader makes the same room. They are held to the largest frame the stream takes
    (32 MiB) and to the most alerts such a frame holds (780,335), and the waiting entries to those a frame has room
    for. What the writer takes, a reader of the same profile takes. Over a bound the writer refuses by name and
    writes nothing, while the session still runs.
  - **Refused** by a reader, by field name: a frame, alert starts or sounds over those bounds, a frame that does not
    decode, rows out of their order, a ring place outside its ring, an unknown kind of ownership line, and bytes that
    end inside a field. A refusal leaves the session's presentation as it was.
  - **Caller.** `regional-scale-load --recovery` writes the presentation after the last cutoff, reads it back into the
    same runtime and writes it again, and reports `presentation_state_bytes`, `presentation_encode_ms` and
    `presentation_decode_ms`. Two encodings that differ are a mismatch and exit 1.
  - **Limits.** A session over one of the bounds has no
    state until it is under them again, and has only the replay of its log. The bytes carry no
    version, profile or digest; the state file that holds them has to check those. What the display's draw of a frame
    holds, from which the engine's own report is made, is not written: until the first draw after a read there is
    none. The tracker, the flights and the alerts are parts of their own (OA-REG-150, OA-REG-152, OA-REG-153).
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tools/oa-regional-session/src/presentation_state_tests.rs`, `src/scale_recovery_tests.rs`.
- **OA-REG-155** What is left of the surveillance beside the tracker and the alert nets is read back as a surveillance
  that makes the same frames at every later cutoff as the one written. It is one part of a session state.
  - **Written.** The feeds and the counts of the input; the raw picture's table and decision; the feed's interval; the
    shed state; each aircraft's altitude evidence, rates, callsign, identity claims, first report, ground record and
    ADS-B emergency status; the reports the clock gate holds; the account of lost tracks; what the status strip shows
    between two cutoffs and the redraws counted; the controller's lines, rings and looks; the status of the special
    use areas; the position's sectors and the open point-outs; the open emergencies and flight status a command reads;
    the mode C intruder pairs open, each with when it was first seen; what the session knows of its rules; the
    scope's brightness, viewing profile, centre and range; the place each data block had in the last frame; the
    neighbours whose link is lost and the notices of the exchange with them that are kept. Floats by their bits.
  - **Written of the track entries.** The marks, start points, manual tags, tag points, releases, coast tracks and
    their points, the aircraft acquired, the counts, and of each area whether it is on. The areas are the run's file,
    named by its digest.
  - **Written of the separation mode.** Each address's radar and ADS-B records, the late plots, the plots given and
    not yet applied, the radars of the site table with their feed states and north markers, the mode's clock, its
    counts and the lists of the last classified frame. The preset's digest, the default volume and the settings are
    written to be held against the reader's.
  - **Written of the weather.** The picture itself and not the name of a file: the store beside a log is bounded and may not
    have taken one. The held file and those that wait, each with its time, grid, counts and its blocks as runs of one block
    byte; the counts of the files, the newest clock reading, the reason of a refusal, the troubles; and the last frame's
    layer, which a redraw publishes. The mode, stale age and most rectangles are written to be held against the reader's.
    The cut is made again from the blocks. What the watch of the directory has given is not written: a session that goes on
    is given again the files still there, and passes them over.
  - **Written of a runway pairing.** The last frame's ghosts and their counts, and the marks and status text drawn of
    them, which a redraw publishes. The pairs are the run's file, whose digest is written to be held against the reader's.
  - **Not written.** What the run's files and settings give again; what a frame or the drawing of a frame builds again
    before it reads it; measurements no frame reads (the rate histograms, conflict alert onsets). The presentation
    (OA-REG-154) and the alert nets (OA-REG-153) are parts of their own.
  - **Refused**, by name, with nothing written: a failed session; a weather
    file staged and not yet applied, or a decoded one that still has its samples; and one holding more radar feed states
    than a site table has sites (4,096).
  - **Refused by a reader**, by name: another area file, or one where the writer had none or the reverse; another
    conflict-alert preset or default volume; other separation settings; radars other than the ones it has; weather of
    another setup, or where the writer had none or the reverse; another pair file, or a pairing on one side only; more than two files waiting, runs that are not the grid's
    blocks, a block byte no decoder makes; and a table over its bound, or out of the order its search needs.
  - **Limits.** The altitude table has no size limit, so its length is bounded only by the bytes there are. The order
    of start points, tag points, releases and coast tracks, which is the order they were entered in, is taken as
    written. A weather file is written in at most 5 bytes a block: 7.7 MB for a CONUS composite, and three may be held.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tools/oa-regional-session/src/surveillance/rest_state_tests.rs`, `src/scale_recovery_tests.rs`,
    `crates/oa-display/src/core/ctl_tools.rs`, `crates/oa-msaw/src/own_rate.rs`,
    `tools/oa-regional-session/src/surveillance/rest_state_entry_tests.rs`, `src/track_control_state_tests.rs`,
    `src/session_state_weather_tests.rs`, `src/session_state_pairing_tests.rs`, `crates/oa-wx/src/state_tests.rs`.
- **OA-REG-156** The whole state of a session is written as bytes and read into a session of the same run, which then
  does in every later cutoff what the written one does. A standby or a restart that begins from it replays the log
  only from there on.
  - **Head.** The magic `OASTATE1`, the length of the whole, the state version, the session rules number, the
    adaptation, the digest of an issued package's manifest, the training mode and the log position (file number, next
    sequence, chain digest of the record before it). A test holds the digest of a fixed state: the version is raised
    by hand with any change of the bytes (`tools/oa-regional-session/src/session_state.rs`, `encode`).
  - **Beside the parts.** The setup records, as the log holds them: those that put into a new runtime what the run
    was given and no part writes. One match over every input kind, with no catch-all, judges them. Then what the
    session knows of an old log it was rebuilt from, the lag the strip last showed, and the positions of the
    quarantine chain, of the entry chain and of the quarantine queue's release chain.
  - **Kept as the log is written.** What the live log keeps of its session, and the setup records, are taken from
    each record as it is written, by the same rule a rebuild reads them with. The setup records are kept up to 1 MiB.
  - **Parts.** Each with its name and length: the tracker (OA-REG-150), the rest of the surveillance (OA-REG-155), the
    alert nets (OA-REG-153), the flights and controller entries (OA-REG-152), the exchange with the neighbours,
    the presentation (OA-REG-154) and what an entry reads of the last frame. The
    SHA-256 of all before ends the state. What the writer takes, a reader of the same profile takes.
  - **Refused** by the reader, by name: torn, altered, another version, rules number, adaptation, package or mode, a
    position the log does not have, a setup record the run refuses, and a part by its name and field. The digest is
    checked before anything is decoded, and nothing of the session is touched before the head, the digest and the
    position are accepted. A session that refuses a later setup record or a part is not to be used.
  - **The draw.** In a run that draws its scope the reader draws the frame it read, on which a redraw and a
    display's report are made.
  - **The exchange with neighbours.** Whether the session has one, then all the bridge holds: our facility and the
    neighbours; each link as it is (OA-IFC-008 to OA-IFC-020), its waiting messages in their wire form; the open
    handoffs and point-outs, what is owed, the handoffs seen, the standing checks and the doubts marked; the bound
    flights, the notices not taken, the frames of the entries made since the last input, the clocks and the counts.
    An entry to a neighbour that waits for its record is written with the other waiting entries. The links are
    written although an engine that takes over makes them new: a standby follows the log first, and the next frame
    there is judged by them. What the last input made (the frames and notices the live session takes) is replaced by
    the next input before anything reads it and is not written, so a live session and one that followed its log
    write the same bytes. A frame that waited at the edge or was on the wire has no record and is not in the state:
    its sender sends it again. A NAM peer session is another exchange and has no state.
  - **Its bounds**, for the writer and the reader alike: 8 neighbours, 64 bound flights, 32 notices of 256 bytes,
    4,096 frames to take, 1,536 doubts marked, and for each neighbour 32 open exchanges, 64 owed, 64 seen, 192
    checks, 32 point-outs withdrawn and 16 feed codes a facility. The reader also refuses a facility named twice,
    a link between other facilities than those it stands between, a frame for no neighbour, and two rows for what
    is kept once.
  - **Refused** by the writer, by name: a session that has failed, whatever a part does not write, a NAM peer
    session, setup records over 1 MiB, and a table over its bound.
  - **Caller.** `regional-scale-load --state-at CUTOFF` runs the synthetic load to that cutoff, writes the state,
    reads it into a new runtime and writes it again, and prints the size, the times to write, hash and read it and the
    resident memory before and at the peak. Two states that differ exit 1. No limit is enforced on any figure.
  - **On disk.** A log that goes on in new files and whose session shows its frames has a state beside each later
    file: `<log>.000007.state` is the session just before the first record of file 7, and its log position is what that
    file's header says it follows. It is encoded when the frame of the cutoff behind which the log goes on has left, so
    it is as old as the file and no second interval is kept. A thread of its own hashes it, writes it under another
    name in pieces of 1 MiB with a sync after each, syncs, links it to its name and syncs the folder. That thread holds
    nothing of the session or the log. One state is written at a time: a file that goes on while the last is being
    written has none, and is counted. Nothing of a state goes into the log. A write that fails leaves no file of it, is
    counted and said on the error stream, and the next file has its own. A file that could not be made, and one begun
    at once for want of a frame, has no state.
  - **Inside a file.** A session that is served (the console and a restarted log) and a standby, while it follows and
    after it takes over, take a state at their first frame or cutoff and then every 30 s of their session between those
    their files begin with (`STATE_EVERY_S`, `input_log_set::states_every`; 0 for none, for all of them):
    `<log>.000007.at000000012345.state` is the session just before record 12345, and its position also says how many
    bytes of file 7 are before that record. It is taken after a frame has left, or behind a cutoff that is followed, and
    not while a file is due, not yet known or a restart is rebuilding. The thread that writes the log hands it on behind
    the evidence of the records before it; the state's thread syncs that evidence, writes the state and reads it back by
    its digest. Only the newest two such states are kept: an older one is removed when two newer are written, so they
    hold about 50 MB and do not add up. One that cannot be removed is counted, said and left. One due while another of its
    kind is being written is left out and counted (the state a file begins with has its own turn); no frame and no record of the log waits for any of it. They are working
    copies and not part of the record: the log link does not send them, so the other machine begins from the states
    files begin with. A standby takes them of its own log, so that when it takes over the older of its two has an
    interval behind it. `regional-scale-load` takes none unless `--state-every SECONDS` asks. None
    are taken while the evidence is in rolling chunks, and a restart then reads from the start of a file.
  - **The state a log began from.** A restart, and a standby, that begins from a state inside a file gives its new log that
    state under the same name beside its own file, which holds the same records before it: the state is at the same place
    there. It is kept as the oldest of the two, written, read back and removed like the others, so that a restart soon after
    another has a state with 20 s of cutoffs behind it. A kill before it is written leaves a restart to read from the start
    of the file.
  - **A standby that follows** writes states too, in its own folder, since it may be the engine that serves: at the record that the followed
    log goes on, the state of the file that begins there. It takes none while a state is still being written, or while what came of its file
    before is not yet known, so that no state has another file's number; those skipped while it catches up are counted and said once, when it
    ends. It costs a follower one state each 300 s of the session and one each 30 s inside a file, encoded between two records,
    and the disk that holds them.
  - **An old state.** When the newest is older than two file intervals (600 s of the session), a host notice of class
    11 in the log puts `SESSION STATE n MIN OLD - A RESTART WILL BE SLOW - REPORT TO TECHNICIAN` (kind 24, subject 10,
    message 885) on the strip, again as the minutes change, and takes it off when there is a newer one.
  - **A session no state holds** (a NAM peer) is asked at its first frame, says once
    on the error stream that it writes none, with the part's name, and shows no line of an old state.
  - **An earlier part.** A log that begins from a state in file N has, beside its own files, `<log>.before`: for each run of files it did not
    write, the first and last number, the path of that log, and the digest of the record behind its last file, which the header of the file
    after it holds too. It is written whole and synced (temporary name, sync, rename, folder sync) before the standby follows. The rows of the
    list of the log it was taken from are carried over, so no list is read through another. One function (`input_log_set::FileSet`) gives the
    path of a file, its evidence and its state by number, and every reader of a log goes through it: a replay, a restart, the evidence, the
    bundle, the standby's tail and its choice of a state. Writing stays in the log's own folder, and the list of a log's own files
    (`log_files`) has none of another folder's. A file found through the list must chain as any other: another log at that path is refused,
    by the path. A reader that needs a file that is not there stops with `files 0 to 6 of this log are at PATH, which is not there`. A standby
    with a state in the own folder needs none of them: the state it began from is copied there by the state's thread once it serves, and until
    then is read where the list says. Nothing is linked: the sealed guard refuses a file with two names (OA-SEAL-002). The lock, stop,
    successor and durable names stay beside the log's own first name, which may have no file.
  - **The folder of the engine before is part of the record** for as long as the record is kept: without it the log cannot be replayed from
    its start.
  - **Two machines.** A copy made by the log link begins at a state, with a `.before` of its own (OA-REG-151).
  - **Kept.** The engine deletes no log file and no state that a file begins with, so a day of a session stays on its disk whole. At the
    synthetic load a day is 288 states of 17 MB at 7,000 aircraft and 24 MB at 10,000 (5 GB and 7 GB), beside a log
    of about 29 GB and 41 GB.
  - **The last frame.** Which plans each track was joined to, and the flight each track carried, are a part too: a
    tag entry and an emergency mark made before the first cutoff after a read are answered and recorded as in a
    session that never stopped.
  - **Limits.** A standby (OA-REG-137) and a restart (OA-REG-109) resume from these bytes. A session with a
    NAM peer is refused by name.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tools/oa-regional-session/src/session_state_tests.rs`, `src/session_state_proof_tests.rs`,
    `src/scale_state_tests.rs`, `src/standby_state_tests.rs`,
    `src/runtime/transaction_tests/emergency_session_tests.rs`, `src/session_state_neighbour_tests.rs`,
    `src/interfacility/state_tests.rs`, `crates/oa-ifc/tests/state.rs`.
- **OA-REG-157** An engine that serves with a standby on another machine shows nothing as accepted that the standby would not have after a
  takeover. Whoever hears the other machine gives the session three things (`OtherCopy`, from `SessionLog::other_copy`): how far the other has
  received the log, how far it has it on its disk, and whether the engine serves alone. A place in the log is the bytes of all its files up to
  there, as the keeper of the copy counts them (OA-REG-151). Numbers only rise.
  - **First wait.** An entry takes effect when the flush that recorded it is on this disk and on the other's.
  - **Second wait.** A frame after an entry's outcome, or after a command or a sign-in that takes effect at once, goes to the displays when the
    other has received the record that says so (`FrameHold`). Only the newest frame is held, those it replaced are counted as missed for every
    display (`Server::miss`), and it goes as soon as the other has what was written when it was made, whatever was entered since. A frame with no
    such outcome since the last that could go does not wait, and nor does a cutoff, a track or an alert, or what a served session logs beside
    each cutoff: that no take waits, that nothing is selected and a console's line that is the last one over again.
  - **Alone** ends both waits at once. Saying so is the seat's act, after it has it written in this engine's own record. When it ends, both waits
    apply again first, then the other has to have on its disk all that the log held at that moment, and only then the record says so no more.
  - **Limits of the waits.** An entry that waited 5 s is refused as before (OA-REG-116), and the refusal waits for the other as an outcome does.
    A frame is held 1.5 s at the most; past that the engine sends no frame until the other has what is needed or it is alone, and says so on a
    line, since it does not know whether it may serve. An outcome that a stopped log did not take is never had by the other, so nothing is shown
    after it unless the engine is alone.
  - **A disk that takes nothing** (`serving_seat::watch_disk`). When a call of the log on the disk has run 2 s while the engine serves, the engine gives
    its right to serve up for good and ends, closing nothing, if a hand over would not be refused (OA-REG-144): it does not serve ALONE, and the standby
    answered in the last 1 s and is in step with a disk that took a write in the last 1 s. It says to the standby and the witness that its run has ended, goes on
    answering until 2 s after the standby has the session, 5 s at the most before that, and its yes is what the standby takes it by: the witness is not
    needed. If it may not give up it stays and says why, and while the call runs its frames wait for no copy. Nothing the copy lacks is shown accepted:
    that waits for the other's disk as before.
  - **A switch ordered from such an engine.** An order to hand over that comes when the call has run 1 s is carried out the same way, with nothing
    closed and no file made; if the engine may not give up it is refused with the reason, and nothing has changed. On one machine, where both engines log
    on one disk, the engine says when a call has run 1 s and its supervisor refuses the order before it tells either engine (OA-REG-140). A call of a
    writer the log has given up counts until it returns.
  - **Limits of that.** The disk is looked at, on one machine, once a cutoff, so an order in the first second or two of a stuck disk is judged as before.
    An order given when the call has run under 1 s begins as an ordinary switch; with a seat the engine then gives its right up at 2 s. A stop mark
    of a writer given up at 10 s still ends the standby of an engine that stayed. Without a seat nothing else is done. With the witness unheard for about 1 s the engine serves ALONE, and an engine that is ALONE stays.
    The standby's place is as it last judged it at a new cutoff of the live log, so a feed of its own that died after the disk stuck is not seen. A standby
    tries its disk in its seat's folder, not in the log's. An engine writes its yes to its seat folder first: with that folder on the stuck disk no yes goes
    out. No display is told that the log stands. A sync that has run 10 s still stops the log, and the standby that follows it with it.
  - **The whole disk stuck**, the log and the seat's folder, as on a machine with one disk. The engine gives its right up as above and can put no yes
    on its disk, so the standby takes the session by the witness's yes. Measured in the tests with two machines and the witness: without a frame
    1.0 s with no command entered and 3.0 s with one, the same where no file call of the log returns. With the witness lost before the disk sticks
    the engine is ALONE and stays, serving without its log. Two faults that leave no engine serving, by reading and not tested: the witness is lost
    as the disk sticks, so that no yes can be had, or the engine's write of ALONE is then the one that does not return and holds its seat. The tests
    hold the file calls of the log and the making of the seat's record, not the process's other calls, and no process of theirs is in disk wait.
  - **The programs.** `regional-scale-load --serve` and `--standby` with a seat take `--other-copy SOCKET.answers`, the socket at which the sender
    of this engine's own log on its own machine says the keeper's two numbers (OA-REG-151); refused without `--seat`. For a standby it is the
    link of the log it writes, which it serves from. A thread sets the numbers, the seat is told of the copy, and frames are held by `FrameHold`,
    with `NO_CONFIRMATION` on the error stream. A program with the option says at its end how many frames waited and how long, in the middle and
    at the 99th of 100. Without the option nothing changes.
  - A session never asked for its `OtherCopy` behaves as before, byte for byte.
  - **Limits.** A supervisor gives no engine the option (row w5-04). An alert that begins in a held frame is late by the wait, under 250 ms at the 99th of 100 over 20 ms each way, as tested with a
    thread for the link. Entries that a restart or a takeover finds recorded take effect without the wait, the engine then being alone.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tools/oa-regional-session/src/entry_wait_tests.rs`, `tools/oa-regional-session/src/frame_hold_tests.rs`,
    `tools/oa-serve-witness/tests/chair.rs`, `tools/oa-regional-measure/tests/serving_seat/stuck.rs`,
    `tools/oa-regional-measure/tests/serving_cli.rs`,
    `crates/oa-display-stream/tests/stream.rs` (`a_display_is_told_how_many_frames_the_engine_held_and_never_sent`).
- **OA-REG-158** The state of the radar fusion is read back into a fusion made with the same configuration and radars,
  which then does with every later plot and report what the written one does. It is a part of a session state.
  - **Written.** A radar's registration estimate with its suspect state and reference slots; a track's code runs; a
    track's per-radar plot histories, its rejected-plot runs and the pair calibrations; a keyed table with each entry in
    its slot; the pool of primary paths with the order of its free slots and each radar's drift samples; the counts of
    the CAT048 and multilateration inputs. Of the fusion itself: its tracker, the queues of reports and plots still
    waiting, the tables of keys, codes, scans and plots already seen, the radar-split and address-adoption tables, the
    time alignment, the candidates, the radar-only track records, the counters, and the logs and records a run turns
    on. Every type is taken apart with no `..`.
  - **Written by a session with radar fusion** (OA-REG-098), with the rest of its state: the SHA-256 of its site table
    and its radar options, the fusion, the watch of each radar's losses and clock, the counts, the paths in the primary
    returns, the position check (its verdict table, the newest report of each aircraft, the radars' registration and
    clocks, its areas and counts) and the record of the key changes, which holds at most 1,024 changes however long the
    session runs and counts the rest. A restart and a standby of the session begin from such a state.
  - **Not written.** The configuration, which the reader is given, and what a call clears or fills before it reads it.
  - **Refused**, by field name: a size that is not the one the reader's configuration gives or that is over a table's
    bound, a registration made for another scan period, calibrations judged on another threshold near a radar than the
    reader's run sets, a radar of another sensor number or period, another configuration or setting of the run (code
    separation, radar split, address adoption, time alignment, a record's room), a slot or a link outside the table, an
    unknown tag, a radar number past the sites or a way past a set's, another site table or radar options, and bytes
    that end inside a field. The writer refuses a table over the reader's bound. A refused read
    leaves the fusion partly read, to be thrown away.
  - **The radars' places** are not written: the site table's digest is, and the setup record of the state names it too,
    so a state read with another site file is refused.
  - **Limits.** The radar periods of the paths in the primary returns are not held against the reader's.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `crates/oa-track/src/core/registration/bytes.rs`, `crates/oa-track/src/core/code_conflict/bytes.rs`,
    `crates/oa-track/src/core/radar_split/bytes.rs`, `crates/oa-track/src/core/fixed_map/bytes.rs`,
    `crates/oa-track/src/shell/fusion/bytes_tests.rs`,
    `crates/oa-track/src/core/primary/bytes.rs`, `crates/oa-track/src/core/wam/bytes.rs`,
    `crates/oa-track/src/core/cat048/bytes.rs`, `tools/oa-regional-session/src/session_state_radar_tests.rs`,
    `crates/oa-adsb-check/tests/restore.rs`.
- **OA-REG-105** A session with radar fusion (OA-REG-098) checks each ADS-B position against the radar's plots of the
  same aircraft (`oa-adsb-check`, OA-TRK-425 to 428) and publishes what it found. The check describes only: it changes
  no track, report, alert or digest of the tracks, and with neither `--radar-fusion` nor a fusion attached it does not
  exist (no frame field, log record, bundle member or memory row of any existing run moves).
  - **Feed.** The fusion records each ADS-B report that reaches its tracker, taken or not, and each radar plot it
    assigns to an address-keyed track, in the order and at the time it applies them (OA-TRK-452); the session reads
    the record each frame after the fusion has advanced, feeds it to the check and empties it. A plot of a radar-only
    track names no aircraft: it is evidence about the radar's clock (OA-REG-098) and none about a report, and no count
    of the check has it. A plot the fusion's own gate refused as too far from the track its Mode S address names is
    fed as an assignment the tracker did not take: that is the case the check is for.
  - **Compare.** A plot is compared with the newest report of its address, carried to the plot's time by the report's
    velocity, if the two are within 3 s (0.5 s for a report with no velocity). Radar errors are the session's sourced
    profile, taken from the fusion's own site list (`radar_fusion`: range 70 m and azimuth 0.08 degree,
    EUROCONTROL 1997 MSSR as quoted in NLR-CR-2004-472 section 7.1 Table 4). The radar site table's
    `PLACEHOLDER_SIGMA_*` values are not used by this path: they feed only the CAT048 decoder's site table
    (`RadarSiteTable`), and the fusion's sites come from `RadarSites::fusion_sites()`. The sites' bias bounds are 0,
    since no sourced residual bound exists, except for a radar whose registration is established (below): a
    radar with an azimuth offset shows as disagreement to that radar alone, and that alone makes no suspect. A report's 95 % radius is its position sigma times
    2.4477; a report with no stated accuracy (the session's `UNKNOWN` sigma, 378.307 m) has no radius and is refused,
    never read as a figure.
  - **What counts as outside.** A radar's own azimuth or range offset looks like a displaced report to that radar
    alone, while a spoofed or faulty position is displaced the same way against every radar. A result outside its
    bound is therefore recorded as outside, and so counts toward a suspect, only if (a) another radar's result within
    15 s was also outside and the two displacement vectors (plot less report, east and north, the slant range taken
    to the ground by the elevation) agree within 4 sigmas of their combined radar noise and twice the report's
    variance, so that one displaced position explains both, or (b) the radar's registration is applied and
    established by the estimator's own figures (used, not suspect, not stuck, range sigma at most 10 m and azimuth
    sigma at most 0.02 degree: `REG_RATE_ARM_SIGMA_M` and `REG_RATE_ARM_SIGMA_AZ_DEG`), the plot is corrected by the
    estimate, and the bound holds 4 sigmas of the estimate's uncertainty. Any other outside result is recorded as
    nothing (it neither counts toward a suspect nor clears one) and is counted as `unconfirmed_single_radar` (no other
    radar's displacement within 15 s) or `radars_inconsistent` (another radar's displacement does not agree). An
    aircraft one radar covers is therefore never a suspect without registration. The 15 s and the figures are ours.
    `aircraft_with_two_radars` over `aircraft_with_results` is the coverage the rule needs.
  - **Outcomes.** Every plot fed ends in exactly one of `checked` (recorded: inside, or outside and confirmed;
    `checked_outside` is the confirmed ones, `confirmed_by_radars` plus `confirmed_by_registration`),
    `unconfirmed_single_radar`, `radars_inconsistent`, `no_report_in_window` (no report held, or too old), `refused`
    (by the library, counted again by its reason in `library`) or `not_comparable` (a radar the site list does not
    have, or a negative time); every
    report ends in one of `reports_compared`, `reports_no_plot_in_window` (replaced or aged out with no plot),
    `reports_not_held` (the table of 12,288 aircraft was full or the time negative) or is still `reports_held`.
    Both sums are identities that the tests assert. `events_lost` counts what the fusion's record of 32,768 had no
    room for.
  - **Thresholds** (ours, none sourced; fixed before the first measurement and not tuned to it). Gate 4 sigmas of the
    root sum square of the radar and report errors, in range and azimuth separately; the newest 8 results, 4 outside
    make a suspect (OA-TRK-427); no result for 60 s makes a stale suspect; a stated radius over 18,520 m (the
    NACp 1 bound) is not a position figure. Reasons are in `adsb_check.rs`.
  - **Published.** `RegionalFrame::adsb_check` (`AdsbCheckFrame`): the counts, the library's refusal counts, the
    numbers of suspects and stale suspects, the addresses in doubt (ascending), the interference areas and their
    overflow (OA-REG-107). It is kept out of the frame's `Debug` text beside `conflict_probe`, so no existing
    evidence digest moves. It is a function of the fusion's inputs alone (no clock, no file), so a replay of the
    input log gives the same frames.
  - **Memory.** Tables are reserved when the radar is attached: the verdict table and the held reports (12,288
    aircraft each), the flagged list, the area tables and the fusion's record, listed as `ADS-B position check
    tables`. The fusion's own `owned_bytes` grows by 8 bytes (the record's pointer) and no more; the two pins of
    `the_543_site_fusion_reserves_a_bounded_amount_once` moved from 67,336,429 and 432,036,949 to 67,336,437 and
    432,036,957 for that reason.
  - **What the report carries.** The session's ADS-B reports carry no NIC, NACp or NUCp as fields: their accuracy
    enters as one position sigma and one low-quality flag (NACp under 8, NIC under 7, SIL under 3, version under 2, or
    any unknown). Integrity loss is that flag going from clear to set between two reports of one aircraft within
    60 s (`integrity_drops`).
  - **Limits.** A plot the fusion assigns by gate (`HOW_ASSOC`) was chosen for being near the report's track, so it
    tends to agree; the plots that carry the Mode S address are independent of position, and the check cannot tell the
    two apart in its counts. A report with no velocity can be compared only with a plot within 0.5 s. An
    aircraft that one radar alone covers, or whose other radars do not agree, is never a suspect without an
    established registration; the coverage of the two-radar rule is in the measurement.
  - **Measurement** (public NTSB STARS recordings A, B and D of the card list, not sealed; `ppb-run adsb-check`
    drives the session's fusion and this check a second at a time; the ADS-B reports of these files carry no velocity,
    no accuracy and a position quantised to 1 arc second, so each is given the 20 m sigma that `oa-ppb` already gives
    them). The first rule, which counted every result outside one radar's bound, made 3 suspects on D, all false: the
    plots of different radars disagreed with one report in opposite directions (+140 m and -649 m, 0.2 s apart), which
    is per-radar azimuth offset. The rule above gives, with the thresholds unchanged: D, registration off, 135,183 plots
    fed, 55,789 checked of which 12 confirmed outside, 494 `unconfirmed_single_radar`, 7 `radars_inconsistent`, 78,893
    with no report, 0 suspects, 0 areas; D, registration on, 179,633 fed, 73,511 checked of which 109 confirmed outside,
    2,009 and 158 unconfirmed and inconsistent, 0 suspects; A, 52,406 fed, 17,567 checked, 0 outside, 85 unconfirmed, 5
    refused (altitude out of range), 0 suspects; B, 84,706 fed, 35,085 checked, 0 outside, 47 unconfirmed, 0 suspects. With
    the first form of the second-radar rule, which did not ask the other radars to agree, D with registration on made
    one false suspect (two far radars agreed with each other against a near radar that saw the opposite), which is why
    the others' results are asked to agree too. Coverage of the two-radar rule, aircraft with results from two radars
    within 15 s over aircraft with a result: D 200 of 212 (94.3 %, 205 of 212 with registration on), A 167 of 223
    (74.9 %), B 236 of 277 (85.2 %). Registration did not establish for any radar of D in this drive (every radar still
    `used 0`, sigma 75 m and 0.12 degree): the file's reports carry the stand-in 20 m sigma, which the registration does
    not take as a high-integrity reference, so rule (b) is shown by the synthetic tests only. No real fault is in these
    recordings, so detection of one is shown by the synthetic tests (a spoof against 3 radars is a suspect; a single biased
    radar, two radars of opposite bias, and two radars against a third that agrees with the report are not; a
    registered single radar with a displaced report is). Cost: the check's own work was 5.7 to 40 microseconds a
    second-step; the whole second-step with the record and check on was inside the spread of the same step without them on
    a loaded machine (first measurement: A 5.44 and 5.87 ms without, 6.01 with; D 27.2 and 26.4 without, 25.2 with).
  - **Tests.** `tools/oa-regional-session/src/adsb_check.rs` (the engine) and
    `tools/oa-regional-session/src/surveillance/tests/adsb_check_tests.rs` (the session).
- **OA-REG-106** An aircraft the check calls suspect or stale suspect (OA-REG-105) is marked on the scope. The engine
  decides (`AdsbCheck::is_doubtful`, from the verdict table: `Suspect` and `StaleSuspect`, which only new results
  clear) and the display draws: the traffic block policy's `identity_claims` byte carries `MARK_POSITION_DOUBT` (8)
  and the block shows the tag `POS?` after the flag tags and the identity claims, at every block level, alone on a
  symbol-only block (OA-DSP-173 draws the claims the same way). It is a policy bit and not a bit of the target's
  flags because all sixteen `T_*` bits are in use and a seventeenth would widen every target and move the memory rows;
  `T_RADAR_DISAGREES` (`RADAR?`) is the tracker's own mark with another cause and is not reused. The mark changes
  nothing else about the block or the track. The tag is row `TAG_POSITION_DOUBT` of the tag table (kind `check`).
  - **For the presentation frame.** A per-track field `position_doubt` (true when the address is in
    `AdsbCheckFrame::doubt`) and the list `areas` with each cell's corners (`Area::corners`); the reference display
    draws both.
  - **Tests.** `crates/oa-display/tests/traffic.rs`, `crates/oa-display/tests/tag_table.rs` and
    `tools/oa-regional-session/src/surveillance/tests/adsb_check_tests.rs`.
- **OA-REG-107** Where several aircraft fail the check or lose position integrity close together in space and time,
  the session publishes the area and the reference scope outlines it (`tools/oa-regional-session/src/interference.rs`).
  Every value is ours, no standard gives one. The grid is fixed cells of 0.5 degree of latitude and longitude (about 30
  NM north-south), wide enough that one terminal area's aircraft fall in one or two cells and narrow enough to say
  where. An area begins when at least 3 distinct aircraft have an event of one kind in a cell inside 300 s (3, so that one aircraft with a bad
  transponder, or two with one fault, do not; 300 s, longer than the 40 to 100 s the check needs to call an aircraft
  suspect, so aircraft that fail one after the other still meet) and clears after 600 s with no event in the cell (twice the
  window). The kinds are `Disagreement` (an outside result of an aircraft that is suspect) and `Integrity` (a drop of
  the low-quality flag, OA-REG-105). Each area is published as its cell, its aircraft count (the most inside one
  window, at most 16), the time of its first and its newest event and its kind, and is drawn as the cell's outline
  in the dim ink on the airspace outline layer. 128 cells are tracked and 32 areas listed; what does not fit is counted
  (`areas_unlisted`, `grid.cells_full`). An outline is drawn with the controls, as the special-use outlines are, and
  its list rows are reserved when the radar is attached. A source that straddles a cell edge is split between two
  cells and may show neither (a limit). Measured on recordings A, B and D (OA-REG-105): no area, since no cell had
  three suspect aircraft and the files carry no integrity.
  - **Tests.** `tools/oa-regional-session/src/interference.rs`, `crates/oa-display/src/core/sua_outline.rs` and
    `tools/oa-regional-session/src/surveillance/tests/adsb_check_tests.rs`.

## Recorded-day streaming (oa-regional-session)

- **OA-REG-081** A session frame makes a bounded number of allocator calls after warm-up, and the address
  index of the frame and the buffers the runtime fills each cutoff (the flight views of a query, the per-track
  flight views, the controller views being built and their sort index) are allocated once, held between cutoffs,
  emptied before use, and dropped with an error so that no row of an earlier or refused cutoff can be read (a refusal inside a cutoff also fails the session, OA-REG-018, so no later cutoff runs on what a refused one held). The rows of the frame stamped at its time are gathered into a vector
  and sorted by address, the live confirmed tracks into another, and the two address lists the frame's
  accounting reads (live tracks and live tracks with no row) are vectors too; all four are created at the
  profile's track capacity on the first frame and emptied, not freed, after each frame, in place of the maps
  and sets built every frame before. Every result is the one the maps gave: the same order (ascending
  address), the same count of rows a later row replaced, and the same refusals (`current track capacity
  exhausted`, `tracker live identity budget exceeded`, `inconsistent tracker output columns`, in the order
  they were met). When more rows are stamped at the frame time than the profile holds tracks, or a column is
  short, the frame uses the exact map walk it used before, which allocates. The frame's `tracks` and `flags`
  are returned to the caller and are sized to the rows of the frame, not to the capacity. `validation/
  oa-session-alloc-check` runs the synthetic scale load (500 aircraft, 40 warm-up seconds, 10 measured) through
  `regional_step` under a counting allocator whose positive control must pass first, and fails when a measured
  frame makes more than 10 allocator calls or 158,500 requested bytes; it prints the digest of every frame,
  track and flag, which is the same before and after the change. The check measures calls, not a zero: the
  frame loop is shell and the vectors the runtime sizes to the profile are still allocated each frame.
  The callsign rows the conflict and terrain lists read (one row per address, ascending) and the symbols
  of unplaced data blocks are held between frames in the same way, in place of a map and a vector built
  each frame; every frame, and so every digest, is the same. `validation/oa-whole-alloc-check` counts every
  allocation and free of the row parser and `regional_step` after the warm-up, by call site with a backtrace
  sample, for the synthetic load and for a recorded hour; `tools/alloc_sites.py` names each site and, in CI at
  500 aircraft, fails on a site that is not in `validation/oa-whole-alloc-check/SITES.tsv` or that makes more
  calls than its line allows. The check lists the sites that remain; it does not show a zero, and it does not
  reach the journal, the console or recovery.
  The join of plans to tracks and the position check of its code joins (OA-FLT-083, OA-FLT-084) are held in the same
  way: the join's lists, the check's table of the cutoff (one row for each code join), its memory of the joins
  confirmed at the cutoff before, its 256-point route scratch and the airport index are reserved when the cutoff's
  buffers are first made (the track capacity, the flight capacity and the adaptation's airports) and emptied, not
  freed, at each cutoff; the check allocates nothing in a cutoff. Measured on the whole-NAS hour (OA-FLT-084): update p99
  191.22 ms (gate 500 ms; 178.59 and 176.47 before the route store was keyed by the plan, more routes then resolving),
  peak resident memory 292,372 KiB (289,804 and 290,680 before). A run that tallies (the measurement) also notes, for each
  agreeing plan outside the corridor, where it stood; that table and the route texts a diagnosis keeps are the tally's, as
  the join's distinct plans are, and a session that does not tally holds neither.
  The presentation frame's sections are reserved as well, among them room for 512 alerts and 512 sounds; a frame
  with more of either allocates.
  - **Tests.** `surveillance/tests/frame_index_tests.rs`, the callsign rows and marks buffer tests in
    `surveillance.rs`, `tools/test_alloc_sites.py`, and the check's own tests; the reserved size of the position
    check's buffers over a run in `code_confirm_session_tests.rs`.

- **OA-REG-082** A limit on the console refuses the one entry that meets it; the session goes on. Three limits
  did end it: 4,096 numbered entries (now a u64 ordinal with no limit, below), the presentation budget of 8,192
  console redraws (now a window of the last 64 frames, below), and the 16 MiB operator journal. Each is now checked before the entry starts, so a refused entry changes nothing and writes no input
  to the input log. The refusal is
  recorded on a refusal record of its own, `refusal-audit.log` beside the entry chain (`entry-audit.log`): an
  append-only hash chain started at genesis, with the entry chain's principals and text rules (`LIMIT REFUSED
  unit=<unit> controller=<name>: <row>`, `none` where nobody is signed on). It is not on the entry chain, in the input
  log, in any frame's evidence or in any digest a replay is compared with, so a replay carries no refusal and a
  session with refusals replays to the entry chain it made live. The file is named in the run's `manifest.tsv`
  (`refusal_audit`) with its hash and is not part of a bundle (a bundle is made from the console-less scale load).
  With no position selected no unit made the entry: the record names the console itself (`ENTRY REFUSED`, OA-AUDIT-020).
  - **Actions.** A numbered entry has a u64 ordinal and a session has no limit on how many it makes: the 4,097th
    and every later one is taken as the first was. Only the largest ordinal (2^64 - 1, which a session cannot
    reach) ends the numbering, with `operator action ordinal overflow; REPORT TO TECHNICIAN`. The row `ACTION
    LIMIT 4096 REACHED` is gone (MSG-143 retired). The script file keeps its own bound of 4,096 actions.
  - **Presentation.** The limit is on the redraws made in the last 64 frames, never on the session. An entry
    starts only while 8,048 or fewer of those are used (it makes at most 16); the last 128 are kept for
    refusal rows and input-loss notices. A typed key is refused, and the line it was part of dropped, when its
    echo could not be drawn. With all 8,192 used a refusal goes to the terminal only. Each frame that passes
    releases the redraws of the frame 64 behind it, so a full window reopens after at most 64 frames and a
    session never ends on it. The window is a ring of 64 counters (`redraw_window.rs`, 272 bytes), the same
    size after two hours or seventy-two, and its clock is the frame sequence, so replaying the input log
    counts the same. The scope's own count (`max_presentation_updates` in the settings text, 8,192) is the
    same window over its frames. At the one-second cadence a normal session makes about one redraw a frame,
    1 in 128 of the window's rate; the window bounds a burst of input, not a long session.
  - **Journal.** An entry starts only with 266,240 bytes (262,144 for the entry, 4,096 for the closing QUIT)
    free; otherwise it is refused, not applied and not logged, and the row reads `JOURNAL FULL; N REFUSED, NOT
    LOGGED; ROTATE THE JOURNAL`. The technician rotates the journal (ends the session and starts a new one);
    until then entries are refused. Rows that are not an entry's own (input-loss and VT rows, echoes, refusals)
    are dropped and counted once the journal is within 4,096 bytes of full. A QUIT that cannot end the session
    writes no row of its own in that room.
  - **Room per entry.** The 262,144 bytes and 16 redraws an entry may need are measured, not assumed: a
    test types one entry of every kind and a NEXT that sends eight queued commands, and fails if any uses
    more; the hold list (at most 1,024 rows under 160 bytes) and a NEXT that refuses eight commands (11
    redraws) are bounded by arithmetic the same test checks. The runner also keeps the largest use of any
    entry so far, and the gate never leaves less room than that.
  - **Events.** A VT release or an input loss clears the scope's selection from the redraws left, down to
    the last. With none left the clear is not drawn, `CLEAR_SELECTION_NOT_DRAWN` is journaled and the event
    goes on.
  - **Counts.** Each refusal is counted by limit and journaled while there is room; the row is drawn on the
    first refusal and at each doubling of the count, so the redraws are bounded. A refusal whose record is lost
    draws a row the same way, by the count of those lost. A closing QUIT writes
    `LIMIT_REFUSALS` with the presentation and journal counts and the rows dropped.
  - **Audit.** A refused entry has no flight, so the flight-entry audit chain (OA-UI-026) takes no record of
    it; the journal row and the count are its record. A limit that needs an audit record of its own is open.
  - **Not changed.** The end-of-session checks (queued commands, unresolved input loss), the native session
    time and idle limits, the script limits and the loss of the input device still end a session.
  - **Tests.** `tools/oa-regional-session/src/operator.rs`, `entry_console_tests`: at 4,095, 4,096 and 4,097
    entries, at 8,048 and 8,049 redraws and with all used, and with the journal at, one byte over, and past
    each edge. Each checks that the session keeps running and that the QUIT still ends it.

- **OA-REG-083** The operated console warns the technician before a fixed-capacity table fills.
  Once a frame, each monitored table reports the entries it holds, its capacity and the entries it
  has turned away since start; the work is the same for every table and allocates nothing.
  - **States.** A table is clear, warning or full. It warns when it holds at least 80 % of its
    capacity (exactly 80 % warns, 79.9 % does not). A warning clears only below 70 % (exactly 70 % keeps
    it, 69.9 % clears it), so a table near a level does not flicker. A table is full when it holds its
    capacity or has turned away an entry since the previous frame; full is its own state, shown and
    counted apart from the warning, and it ends when no entry is turned away and the table has room.
    A table that replaces its oldest entry when it is full counts each replacement as a refusal.
  - **Output.** A change of state prints one line on standard error, the technician status output the
    console already uses for its start memory line and its log summary, naming the table, its
    entries and capacity, the percentage and the entries refused so far. When the session ends, one
    line counts the warnings and full states raised. A session that raised none prints none. The
    scope, the frame files and every digest are unchanged, because nothing is written into them.
    Warnings go to standard error until a monitor-and-control interface exists; that is a known limit.
  - **Our own choice.** The 80 %, the 70 %, the once-a-frame reading and the full state are Avila
    Labs' own choice. No FAA source gives them.
  - **Tables and what a full one does.** The count column is the refused figure the monitor reads;
    "none" means the table reports no count and its refusal is the explicit one named.

    | Table | Capacity | When full | Count read |
    | --- | --- | --- | --- |
    | Track table | the profile's tracks (12,288) | the report is refused; a source's aircraft that nothing backs are refused earlier (OA-TRK-450) | `capacity_refused`, `pool_refused`, `flood_held` |
    | Conflict alert candidate pairs | the profile's pairs | the nearest are kept, the rest dropped | `candidates_dropped` |
    | Conflict alert open alerts | 32,768 | the alert is not opened, unless an alert only held can give its place (OA-CA-076, `open_evicted`) | `open_dropped` |
    | Conflict alert log, altitude-loss log | open alerts, tracks | the entry is dropped | `overflow` |
    | Barometric evidence | no limit (expiry at 600 s) | nothing is refused | `baro_table_full` (0 but for the full record of a session with radar, OA-REG-098) |
    | Fast reported rates (OA-CA-064) | 1,000,000 | the aircraft has the default bound | `fast_rates_table_full` |
    | First reports | the profile's tracks | the report is not kept | `first_reports_overflow` |
    | Terrain warning open alerts | `max_open` | the alert is logged at once and dropped from the table | `open_full` |
    | Flight table | 8,192 | the operation is refused as table full | table-full refusals |
    | Input log records, bytes | 16,777,216; 4 GiB | logging stops, the session goes on and the inputs are counted unlogged | unlogged inputs |
    | Console journal | 16 MiB | the push is refused with an error | rows refused |
    | Rejected rows | 128 | the row is counted, its line is not listed | `rejected_rows_unlisted` |
    | Ended alert controls | 64 | the end is not held and counts as an event loss, shown on the safety banner | inhibit-table event overflow |
    | Lost alerting tracks | 8 | the oldest is replaced; every drop is also in `alerting_track_dropped` | replacements |
    | Terrain alert markers | 128 per frame | the marker is left out and counted as omitted | omitted, summed over frames |
    | Route revisions and fences | 256 held at once (8,192 in the flight-plan profile) | the route is refused with an explicit error until the retirement pass frees room; nothing counts the session's lifetime (OA-REG-028) | none |
    | Route cursors | 256 held at once | the cursor is refused with a quarantine reason until the retirement pass frees room | none |
    | NAM filed plans | 8,192 | the plan is rejected as a runtime refusal | none |
    | Conflict probe flights | the flight table's 8,192 | a flight beyond it is refused by the session before the probe sees it | none |
    | Conflict alert onset open table | the open-alert capacity | the closed alert is counted | `overflow_closed` |
    | Conflict alert onset records | 262,144 | the record is counted | `records_dropped` |
    | Entry audit chain | no cap on records | an entry the log cannot write (a failed write or a full disk) is refused, not applied and counted; the table raises full at once and a gap record with the count and the times is written ahead of the next entry the log takes | entries lost since the session began |

    The entry audit file has no cap on its record count and is hashed for the manifest by streaming, never held
    whole (row w2-66); the safety nets do not depend on it and carry on while it is in alarm. A write that fails
    part way is rolled back, so the file stays at its checkpoint. A full disk is not checked for ahead of a write
    (the crates forbid unsafe code and std has no free-space call); that design is chosen: the failed write, the
    gap record and the full status on the technician's line cover it. The status line reads NO LIMIT for this table.
    If the cut that undoes a failed write also fails, the log holds a partial record: the process stops writing it,
    refuses each later entry with the cause (MSG-532) and counts it as lost. The loss count and any gap still open
    when the session ends are written to the manifest (`entry_audit_lost`, `entry_audit_open_gap`), after a last
    marker is tried; that marker moves the end of the chain, so the manifest names the final position
    (`entry_audit_final`, count and tail). Entries refused where no slot could count them (the bookkeeping is
    full, or the path has a `..` where nothing exists yet) are counted for the whole process, shown on the fill
    line and written as `entry_audit_uncounted`. A different file under the audit path in mid-session is not taken
    for a new chain: the open gap stays and the change counts as one loss; only a genesis append over a missing or
    empty file starts the count again. The independent watcher verifies the records added since its last poll and
    re-verifies the chain from genesis in chunks of its record bound per poll, so a record changed after it was
    verified is found within one cycle of count divided by the chunk, rounded up, polls; its first poll, and every poll after an error, walks the whole chain, and any other poll reads the new records and at most one chunk. The session remembers the byte length of its chain as each append leaves it; an append finding another length (records removed or inserted in the middle, the file replaced) is refused as a break, not a gap: counted for the fill row and the manifest, the append error being the technician's alarm. An audit file that exists but cannot be read as a chain refuses the start (MSG-537). A relative audit path is made absolute against the working directory when the audit input arrives (one that cannot be is refused, MSG-535), so the bookkeeping, which is by path for the whole process, cannot be made stale by a change of working directory; one session per process is assumed. A session that recorded a gap cannot be reproduced byte for byte by replay, because the
    replay's chain has no marker. The recorded-hour importer's quarantine queue (128 per source) is not held by the console
    session and is not monitored; its full state is counted per source as `queue_full_manual_events`.
    The first-report, alert-log, alert-marker and conflict-probe rows share their count with other
    causes; the monitor reports the figure as given.
  - **Tests.** `tools/oa-regional-session/src/fill_monitor.rs` (79.9 %, 80 %, 70.0 %, 69.9 %, full,
    refusals, replacement, each table's capacity), `tools/oa-regional-session/src/track_counts.rs`
    (a full lost-track list) and `tools/oa-regional-session/tests/fill_monitor.rs` (the track table
    of a real session).
- **OA-REG-084** `regional-nuisance --clip FILE [--msaw]` runs the clip through the regional runtime with conflict alert on a synthetic preset
  (5 NM and 1,000 ft everywhere, 3 NM and 1,000 ft below 10,000 ft in a box of 0.5 degree by 0.6 degree around
  each of 30 airports, whose reference points are those of FAA NASR `APT_BASE.csv`, 28-day cycle effective 29 October 2026; the volumes and minima are invented for the measurement, not an FAA adaptation) and, with `--msaw`, the synthetic
  terrain floor, and prints after the report every conflict alert and terrain warning of the run: the count,
  the rate per hour per 100 aircraft, the duration distribution, the alerts under 3 s and the alerts raised
  within 120 s of the clearing of the previous one for the same pair or aircraft, each by class. The classes
  are judged on the last recorded report of each aircraft, not on the tracker, and the table prints every
  class rule. It changes nothing the session presents. The `nuisance` input of `.github/workflows/measure.yml`
  runs it on the real recorded hour; it is a report and gates nothing. `--preset FILE` takes another conflict-alert preset
  of facility ZAU in place of the synthetic one, `--separation-config FILE` the session's own 3 NM settings (OA-CA-091), and
  `--ca-inhibit FILE` rectangles in which conflict alert is inhibited for the whole run (OA-CA-035), after which the report says
  how many alerts they hid, for how long, and how often one was shown again.
  `--radar DIR` gives the session the plots `oa-sensorsim --grid` made of the clip, through its radar fusion (OA-REG-098), and
  `--adsb-gaps EVERY,LENGTH_S,PERIOD_S` keeps from it the ADS-B of every so many-th aircraft for that long in each period; the
  alerts are judged on all the reports. The report gives the time of a frame's step. `--spells FILE` writes each unbroken time an
  alert was shown and whether it sounded in it, and `--compare-spells FILE FILE` says of two such runs of one clip, for each net,
  how many aircraft or pairs were alerted, the spells, the sounds started, the spells the second run lost, began later or
  sooner, or added, and the seconds of the first run's spells the second did not show: how many, in how many spells, the longest
  stretch, and how often the alert was shown again after one and sounded.
  The list of alerts (`--list`) gives each pair's recorded altitudes and climb rates at the first cycle and the seconds to
  the loss predicted then.
- **OA-REG-103** `regional-nuisance` also prints, for the clip, the load of the alert lists and the alarms the sound list
  would have made (rows w2-72 and w2-69), and counts the conflict alerts in the FAA's seven nuisance categories
  (FAA TC-07/22, HFES 2008) as far as a recording can tell them apart. Each frame the open alerts are put in the
  written order of OA-CA-074 and the first eight have a row: the report gives the open alerts in a frame (mean, most,
  and the number of frames at each count), the alerts that held a row when they opened, that waited for one and that never held
  one, and the worst wait for a row. An alert sounds in a frame in which its pair is not diverging (OA-CA-075) and a
  pair with no track in the frame sounds; the report gives the alarms per hour and by grade. Acted on is a proxy,
  stated in the report, since a replay has no controller: the alert sounded and ended because its pair left conflict
  (not a ground report, a change of key or the end of the clip) after a life of at least 20 s. The categories are
  tracking error (a coasting, uncertain or unconfirmed-identity flag), repeat (within 120 s of the pair's previous alert),
  obnoxious (under 20 s), no action needed (the other nuisance), and needed or unverifiable apart from the nuisance
  ones; already addressing, someone else's problem and other separation type need a controller and are counted 0 and
  named so. It also prints the open alerts per frame without the pairs of two candidate rules, counted and not
  applied, and the tracking-error alerts by cause (row w2-72): each in the first of one aircraft (the tracker's
  `AF_SAME_AIRCRAFT`, or under 0.1 NM and 100 ft apart at the first second), position jump (a displacement over
  1 NM at over 1,000 kt between consecutive recorded reports in the 30 s before its start), altitude error (a step
  of 1,000 ft or more at over 10,000 ft/min in the same reports) and coast or extrapolation (a coast or uncertain
  flag when it opened), else other, with the alerts that have each property whatever else they have, and each
  cause's open alerts per frame, mean, share and most. What the recording does not show, such as a report the
  tracker refused, is in no cause. It changes nothing the session presents, and runs on the public hour through the `nuisance` input of
  `.github/workflows/measure.yml`. Tests: `tools/oa-regional-measure/src/scale_alert_load_tests.rs`, the category
  tests of `scale_nuisance_tests.rs` and `scale_tracking_causes_tests.rs`.
- **OA-REG-086** The per-track flight view rows of a cutoff hold a place in a table of the corroborated flight
  views, not the 336-byte view each, so a track with no flight costs one small row (at most 48 bytes, where it
  cost 376) and 12,288 rows are well under a megabyte. The runtime keeps the table between cutoffs with the
  other frame buffers and empties it before each cutoff. Frames, digests and every refusal are unchanged.
  Evidence: on the real recorded hour (`measure.yml`, `real_hour`, three runs) the peak resident memory fell
  from 54,676, 54,864 and 54,972 KiB to 52,384, 52,500 and 52,480 KiB.
- **OA-REG-085** A data block is on the aircraft it names, and the session measures that on the frames it draws
  (`regional-scale-load --clip FILE --render --tag-audit`, or `--tag-audit-strict` to fail the run on any finding).
  The truth is the recorded ADS-B report stream: a report carries its ICAO address, so the identity a block may
  show for an address is the address in hex or the callsign of that address's own newest position report. Three
  measures are counted on every displayed target of every frame.
  - **Misassociation.** The identity row of the block (its first row that is not an alert or doubt tag row,
    when a second such row, the altitude, follows it; an altitude-only block has none) names another aircraft (the identity the track carries into the target columns is checked the same way on every
    target, whether or not its block draws it, and a row that differs from the columns is checked too), meaning it is neither the address in hex nor the callsign of the address's newest
    report nor one the address ever reported; or the target symbol lies more than 1.0 nm plus 0.03 nm for each
    second of report age (and 600 knots more when the report carries no velocity) from where the address's newest
    report, carried to the frame time by its own velocity, puts the aircraft (a report older than 20 s is not used), counted apart when the track is already marked in
    doubt (coasting, uncertain, movement or identity unconfirmed) and when the address's own reports have
    jumped over 1,500 knots across at least 1 nm, which says two aircraft share the address; or the address has no report.
  - **Swap.** Two blocks of one frame each show the other's identity, or each target lies where the other
    address's report puts the aircraft and not where its own does. The pair counts once as a swap and not as
    two misassociations.
  - **Drift.** The block's text lies more than 32 px from the symbol centre and no leader line that starts inside
    the target's own symbol (the box of 9 px up and left of the centre and 10 px down and right) ends within 8 px of
    the text; a block nearer than that is drifted too when a leader line leaves its symbol and none ends at the
    text; or the block shows a callsign its address reported earlier but has since named another, which is what a
    track restart leaves behind; or it shows the address in hex while the reports its track had taken have named a
    callsign (unless two callsigns were heard at one instant, or the newest named is a change no report has
    repeated). The callsign of an address's newest report, here and under Misassociation, is that of its newest
    report that carried one; what it had named before its track began is over, and a silence the track outlives ends nothing. A block farther than the leader cap and a block
    the declutter hid with a leader line still leaving its symbol, whoever drew the line, are drifted as well.
  - **Report.** Block-frames and distinct addresses per class, and the first five examples of each with the
    address, the second of the clip and the receipt time, how many drawn blocks lie in each distance band from their
    symbol, and how many reports put one address two places no aircraft could have flown between (over 1,500
    knots and 1 nm), which is evidence that two aircraft share an address. The owner mark and tag rows are not identities. A block the declutter hid shows no text and is counted as hidden, not as detached. The audit only
    reads the frame: no frame, hash or decision changes with it on.
  - **Leader.** When the declutter moves a block it moves the block's leader line with it: the line runs from
    8 px out of the symbol centre, on the way to the nearest point of the moved block, to that point (and has
    no length when the block is within 8 px of the symbol). A block left where it was drawn keeps its leader line
    when that ends within 8 px of it, and is joined the same way when it does not (a block of a tag row alone).
    A block drawn with no leader line (it sat on its symbol) is given one when it moves away. Every drawn block is
    joined to its symbol.
  - **Leader cap.** The leader line is at most 160 px long, measured as the distance from the symbol centre to the
    nearest point of the block: sixteen times the 10 px text height of a data block, eleven row pitches, the
    fourth ring of places the declutter tries (OA-DSP-149). The value is ours; no public STARS or ERAM document gives one. The
    cap is part of the search: a place beyond it (the diagonals of the 160 px ring, 226 px to the box, and the
    320 px ring) is skipped and the next one tried, then the shortened block in the same places, so a block that
    fits within the cap is found there. A block that fits nowhere within it is not placed, and counts with the
    other blocks not placed (`DATA BLOCK +n NOT PLACED`). A block with alert tags (`CA`, `LA`, `ALT`, `RTE`,
    `SUA`) is not held to the cap: it takes the nearest clear place at any distance, or a full one a shortened
    form, whose last row ends in `»` (OA-DSP-085). When it has none its symbol has the dashed outline, as with a block with a
    doubt tag: a block with a tag is not shown for want of a place.
  - **Crossings.** The audit also counts the leader lines drawn, those that run through another block's box, and
    the pairs of leader lines that cross, and prints them as `leader crossings` (the line of a block meets its own
    symbol and its own box, so neither counts), with the number of lines drawn and the rate of the first to the
    second. On the recorded hour the lines through another block's box numbered 186,844 with the placement of
    OA-DSP-149 (244,730 before it), a rate of 0.8719 for each leader line drawn. Connor decided on 12 December 2026
    that the job's limit is that rate and no longer the total: the total grew only because alerted aircraft now
    draw full blocks, while the lines through another block's box for each line drawn fell from 0.872 to 0.869.
    That rate was measured on the 962 x 600 frame. The least frame became 1200 x 604 for the 10 px safety row
    (OA-DIS-034), and the audit draws at the least frame; with more room around the scene more blocks are placed
    on long leader lines, and the rate on the same hour became 211,574 of 230,570 lines, 0.917612 (on the same
    seconds the old code at 1200 x 600 reads the same as the new code at 1200 x 604, so the width alone moved
    it), which Connor made the limit on 17 December 2026, over the whole hour. Connor approved another on
    23 December 2026: 1.038 in each half of the flash by itself, because an average over the hour looks
    better when labels are missing in one half. The job fails when either half is above it, compared as
    integers (lines through another block's box times 1,000 against lines drawn times 1,038) so no rounding
    decides it (`.github/scripts/check_tag_audit.py`), when a half has no leader line, when the
    blocks drawn for aircraft in an alert are fewer in one half than 95 in 100 of the other's or fewer than
    21,000 in either, and when a row it reads is missing or there twice (OA-DSP-149). The rate over the whole hour and the pairs of crossing lines are figures. The scope of that hour is the
    whole of the United States at a range of 1,600 NM, where thousands of symbols lie under each block.
  - **Halves of the flash.** The audit prints the same figures once more for the frames of each half of the
    flash, the aircraft in an alert apart from the others: the blocks drawn with the altitude and without it, the
    aircraft with no place for a block, the blocks beyond the leader cap, the leader lines and those that run
    through another block's box. The rate over every line of a half is held to the limit and the blocks
    drawn for aircraft in an alert to the two counts above; the others are figures. The tags the audit reads on a block are the display's own list, every grade of `CA` included.
  - **Hidden block.** A block the declutter hides draws no leader line: its line is taken off the frame, the
    line a later pass of the frame drew for it included.
  - **Callsign.** A track holds the callsign its reports last said, and the scope's callsign table holds it for
    each displayed track. A report without a callsign says nothing of it: the one held stands while the track goes
    on (an aircraft sends its callsign in a message of its own, and on recorded traffic about one report in four
    carries it). It goes with a resynchronisation, with a late report that makes the track be filtered again,
    with a move the track could not have flown, confirmed or not, and with that move being put back (what the moving
    report itself names is the first name of the new place), with the track, and
    when no report of the track has been read for the time a track without one is kept. A track that holds none
    shows the address; a flight plan's callsign still replaces either. A report whose callsign differs from the
    one held is a conflict and drops it; the next report with a callsign is held, whichever of the two it says,
    so the block shows the address until then. The same name is what the flight association (OA-FLT-083), route
    conformance, level bust, the conflict probe, commands by callsign, the tags, the lost-track line and the
    conflict alert's names read. The table is counted in the memory report (`scope callsigns`). The table is kept
    current as the evidence changes. A report counts as its track's newest when its source time is its own
    track's newest update (not the newest of all tracks, which other aircraft's reports can put ahead of it).
  - **Tests.** `surveillance/tag_audit.rs` (every class, the exact tolerances, the 32 px edge, the symbol box a
    leader starts in and the 160 px cap) and
    `scale_clip.rs` (the flags, the refusal without `--render`, strict against report mode), and
    `surveillance.rs` (a moved block's leader line, the callsign table following the reports).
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
  - **Tests.** The unit tests in `tools/oa-regional-input/src/recordings_stream.rs`.

## Facility bundle and portability (oa-regional-session)

- **OA-REG-091** `regional-bundle export RUN_DIR OUT_DIR` makes a facility bundle: the new directory OUT_DIR holding
  `adaptation.snapshot` (the adaptation package the log was written for), `input.oalog` (the input log of OA-REG-076),
  `input.oalog.evidence` (the evidence lines the live run wrote beside it), `settings.txt` (the session settings),
  `build-id.txt` (the build id of the program that wrote the log, one line `commit <40 hex digits>`, with the suffix ` (tracked files modified)` when `oa-build-info` gives it) and
  `MANIFEST`. A log that went on in later files is carried with all of them (`input.oalog.000001` and
  `input.oalog.000001.evidence`, then `.000002`). The `MANIFEST` is text of at most 4 MiB: its format name, one `file` line for each of the five files above
  and then for each later file and its evidence, with the file's SHA-256 and length in bytes, the record count of the log, and the state digest and the pixel digest of
  the last published frame. The run directory holds the log and evidence as `session.oalog` and
  `session.oalog.evidence` and the other three files under their bundle names; `regional-scale-load --recovery DIR
  --keep` leaves such a directory for the synthetic load, with `--render` so the frames have pixels. Export copies each
  file in one bounded pass while it hashes it, walks the chain of the copy with the input log's own reader, takes the
  digests from the last `frame` line of the evidence, and refuses a run whose evidence has a line for a stop of the log,
  no frame, or a count of lines other than the count of records. A run whose log stopped is refused first and by name,
  wherever the stop is stated and where only the entry chain beside the log shows it (OA-REG-078, A stopped log), as it is
  not a whole run. The bundle it made is verified (OA-REG-092) before the
  receipt is printed; a run that does not make a good bundle leaves no OUT_DIR behind, and an OUT_DIR that already
  exists is refused and left alone. The receipt gives the `MANIFEST`'s own SHA-256, the record count, the two digests and
  the build id, one value to a line. The `MANIFEST`'s SHA-256 is the one number to hand to the receiver by a way other
  than the bundle: it closes what the log's chain cannot, a log cut at a record boundary, because a prefix of a log is a
  valid log and is no longer the file the `MANIFEST` names. The settings of the one kind the bundle replays, the
  synthetic scale load, are four lines (the format name, `kind<TAB>scale-load`, the variant `conus` or `dense`, and
  whether the scope was drawn).
  - **Signature.** The export also writes `MANIFEST.request`, the canonical bytes a signer signs:
    `OpenATCA-Bundle-Manifest-v1`, the `MANIFEST`'s SHA-256 and its length, each on a line. The `MANIFEST` binds every
    other file by digest, so a signature over the request covers the whole bundle. The signatures come back as
    `MANIFEST.sig` (the format is the `oa-bundle-sig` crate's, `crates/oa-bundle-sig/src/lib.rs`, shared with the signing tool): a format line, `key_id`, the request's SHA-256
    and one signature each for ECDSA P-384 with SHA-384 and ML-DSA-87, in that order (the cryptography policy draft),
    in one exact form of at most 16 KiB. `regional-bundle import BUNDLE` refuses a bundle with no `MANIFEST.sig`, one in
    another form, one made over another `MANIFEST`, and one a `BundleVerifier` refuses, before it reads the other files,
    then does what `verify` does. This repository makes no signature and holds no key, and the session crate links no cryptographic library.
    The verifier of `import` is `ProgramVerifier` (`tools/oa-regional-session/src/bundle_program.rs`): it runs the signer as a
    separate program, `PROGRAM verify BUNDLE KEYFILE`, with only the data root (`OPENATCA_DATA`) in its environment, where `PROGRAM` is the path given by
    `--signer` (never looked for on `PATH`; a path with no directory part is refused) and `KEYFILE` the pinned public key
    file given by `--trust`. It accepts only when the program exits 0 and prints exactly `BUNDLE: both signatures verify`,
    and refuses otherwise with the reason: no program given, no key file given, program missing or not runnable, exit
    non-zero (naming the ECDSA-P384-SHA384 or ML-DSA-87 signature when the program says that one failed, else the status
    and its first line), output not understood (the program is killed and refused if it is still running after 60 s), key file unreadable, or key file changed while the program ran. With
    neither option `import` still refuses every bundle (`NoVerifier` is the check's default and is kept for tests). A
    bundle that is accepted prints `trust_key_sha256`, the SHA-256 of the key file the signatures were checked against,
    after the lines of `verify`. `verify` and `replay` are unchanged, take neither option, and read a bundle with or
    without the two files. The signing tool `tools/oa-bundle-sign`, built apart from the main workspace (its own `Cargo.lock`, built and tested
    only by the `bundle-sign` job of `.github/workflows/lane.yml`), signs the `MANIFEST`'s request with both algorithms
    and verifies a `MANIFEST.sig` against a trust file that pins each `key_id`'s two public keys; both signatures must
    verify, and a file with one algorithm, an unknown `key_id`, another `MANIFEST` or a flipped bit is refused by its own
    reason. It refuses to run if the linked library is not in FIPS mode. Built from AWS-LC FIPS 4.2.0 through
    aws-lc-fips-sys 0.14.2. The validated module is AWS-LC FIPS 4.0.0 (CMVP 5595/5596). The ECDSA, ML-DSA, SHA and
    bcm.c sources are identical to the certified source (checked 10 Dec against commit 1276fc7d, archive sha256
    33b5443d...); cipher.c, e_aesccm.c, dh.c, p_hkdf.c, p_hmac.c and p_kem.c differ, so this binary is not the validated
    module (open item BUNDLE-SIGNER-VALIDATED-MODULE). This build is not described as FIPS validated, and `import` relies on whichever signer
    program it is given; the one an installation relies on must be the validated module (same open item).
  - **Tests.** `tools/oa-regional-session/src/bundle_tests.rs` (a good bundle, the export refusals, the settings and
    the digest and count spellings) and `tests/regional_bundle_cli.rs` (a kept scale load exported, verified and
    replayed through the programs, and the usage errors), `crates/oa-bundle-sig/tests/sig.rs` (the request, the signature
    file's form and the check against a `MANIFEST`), `tools/oa-regional-session/src/bundle_program_tests.rs` (a stub signer program for the accepted case, each refusal and the missing
    program, key file or path, and the real signer when `OA_BUNDLE_SIGN_PROGRAM` names it, which the `bundle-sign` job sets),
    `tools/oa-regional-measure/tests/regional_bundle_cli.rs` (`import` through the program), and `tools/oa-bundle-sign/tests/sign_verify.rs` and
    `tools/oa-bundle-sign/tests/module_identity.rs` (real keys made for each test, never committed).
- **OA-REG-092** `regional-bundle verify BUNDLE [--manifest-sha256 HEX] [--allow-build]` reads nothing but the bundle and
  applies no record. Each file is opened once and read once: the adaptation snapshot, settings, build id and `MANIFEST`
  into memory, which verify and replay then use and do not read again, and the log and the evidence through a reader
  that hashes and counts what the check reads, which runs to the end of the file whatever the check found. A file is
  never opened a second time by name. The first thing wrong is the refusal, with one reason each, in this order:
  `NAME: a symbolic link is refused` for BUNDLE or anything under it that is a link (tested with `lstat`, so the target
  is not followed); `PATH is not a directory` for a BUNDLE that is not one; `missing file NAME` for any of the six
  files; `unlisted file NAME` for any other file, also in a directory inside it; a `MANIFEST` over 4,096 bytes, or one
  that is not UTF-8 or not exactly the form of OA-REG-091 (`MANIFEST line N: ...`, with lower-case digests and counts
  of one spelling); `MANIFEST sha256 X does not match the receipt Y` when `--manifest-sha256` is given and the
  `MANIFEST` is not the exported one; `NAME: sha256 or length differs from the MANIFEST (file altered)` for the first of
  `adaptation.snapshot`, `settings.txt` and `build-id.txt`, in that order, that is not the file listed; a settings file
  that is not the form of OA-REG-091; `build-id.txt: not one line ...` when the build id is not one line, `commit <40
  lower-case hex digits>` with the one optional suffix, whatever `--allow-build` says; `build id 'X' is not this
  binary's 'Y' (--allow-build accepts it)` when it is well formed and not the commit this program was built from,
  unless `--allow-build` is given; then, from the log read once, `input.oalog: sha256 or length differs from the
  MANIFEST (file altered)` when the whole file is not the one listed, `input.oalog refused at record N: REASON` with the
  reason of the input log's own reader (a flipped, dropped, repeated or reordered record, a record over its bound, a cut
  inside a record, and a log written for another adaptation, which is read against the SHA-256 of the
  `adaptation.snapshot` in the bundle) and `input.oalog holds N records, the MANIFEST says M`, which is what a log cut
  at a record boundary and a `MANIFEST` made again for it leave; then, from the evidence read once,
  `input.oalog.evidence: sha256 or length differs ...`, `input.oalog.evidence: the run's log stopped, so the run is not
  a whole one` for a line that is the stop mark or the unlogged mark, `input.oalog.evidence line N: not an evidence
  line`, `input.oalog.evidence: the run published no frame`, `input.oalog.evidence holds N lines for M records` for a
  count of lines (a last line with no end of line counts) other than the records, and `input.oalog.evidence: the last
  frame's state digest X is not the MANIFEST's Y` (or `pixel`). A file over its bound is `NAME: input exceeds byte
  limit`, and a settings file or build id that is not UTF-8 text is `NAME: not UTF-8 text`. Verify and replay print,
  after the receipt's values, `manifest_pinned<TAB>yes|no` (whether `--manifest-sha256` was given and matched) and
  `build_policy<TAB>own|allow-build`, so that a script can refuse a bundle that was not pinned. Exit 0 for a good
  bundle, 1 for a refusal with the reason on the error stream and nothing on the output stream, 2 for a wrong call.
  - **What the build id proves.** It names the commit the program was built from, as `oa-build-info` read it. It is
    not a hash of the program or of its source: it does not bind the bundle to an executable, and a program built
    from other source can print the same id. The drill's runners all build the one commit.
  - **Tests.** `bundle_tests.rs`: a tampered byte in each of the five kinds of file, in verify and replay, the log cut
    at a record boundary (by hash, and by count with the `MANIFEST` made again) and inside a record at four places, the
    wrong adaptation, each of the six files missing, an extra file and an extra file in a directory, a link as a file,
    a directory and the bundle itself, a path that is a file, each small file at its limit and one byte over, a log and
    an evidence file over 4 GiB, a `MANIFEST` and a settings file that are not text, the `MANIFEST` edited in a file
    digest, in the record count and in the state digest, a `MANIFEST` of each wrong form, a build id of each wrong form
    and an unknown build id with and without `--allow-build`, evidence with a stop mark, an unlogged mark, a missing
    line, no frame and a line that is not evidence, and a last frame whose digests differ in the evidence and in the
    `MANIFEST`; `tests/regional_bundle_cli.rs` for the exit codes.
- **OA-REG-093** `regional-bundle replay BUNDLE [--manifest-sha256 HEX] [--allow-build]` does what verify does for the
  files held in memory (OA-REG-092), builds a runtime from the bundle's `adaptation.snapshot` alone with the settings,
  and applies the records of the log with the input log's own replay (OA-REG-077), holding in memory no more than the
  largest record. The log and the evidence are each opened once, read through a reader that hashes them while the replay
  streams them, and read to the end; at the end the file is refused as altered if its digest or length is not the
  `MANIFEST`'s. Each record's evidence line is compared with the line the live run wrote. The refusals at the end are
  in this order: a log or evidence file that is not the one listed; the first record that differs, with the live and the
  replayed line (`record N (frame S) differs`), which comes before any fault of the log's chain; `input.oalog refused
  at record N: REASON` for a fault of the chain; `input.oalog holds N records, the MANIFEST says M` when the records
  compared are not the `MANIFEST`'s; `input.oalog.evidence holds N lines for M records` when the evidence has a line that
  is not a record's, such as the stop mark or the unlogged mark, or lacks one; and, when every line is equal and the
  `MANIFEST` is not, `final state digest X differs from the MANIFEST's Y (last frame, record N)` (or `pixel`). A match
  prints `replay matches the bundle: N records`, then `state_sha256`, `pixels_sha256`, `build_id`, `manifest_pinned` and
  `build_policy`, one to a line, so that a script can compare the replays of two machines. When the settings say the
  scope was not drawn the pixel digest is the zero digest and a match of it says nothing, so the export receipt, the
  verify output and the replay output each add the line `pixels<TAB>not rendered` after the build id.
  - **Tests.** `bundle_tests.rs` (a replay that differs by one evidence line, by the state digest of the `MANIFEST`,
    the evidence refusals above, a difference reported before a fault of the chain, a file that is not the listed one, a
    wrong receipt number, and the chain faults below with the `MANIFEST` made again: a flipped, a dropped, a repeated
    and a reordered record, a record over its bound, an empty log and a log of no records)
    and `tests/regional_bundle_cli.rs`.
- **OA-REG-094** The limits of a bundle are the log's. A record is at most 8 MiB (`MAX_RECORD_BODY_BYTES`) and a log file
  at most 4 GiB (`MAX_LOG_FILE_BYTES`); the evidence file has the same 4 GiB bound, the adaptation snapshot 64 MiB (as
  the session reads one), the settings 4,096 bytes and the build id 512, each read no further than its bound and refused
  by name at one byte over. A replay of a log of any length holds one record in memory. A bundle is not signed and has no
  authenticity. A forger who changes the files, the `MANIFEST` and the receipt together is not detected, so the receipt's
  number must come by another route than the bundle, and it proves that the files are the ones exported and not who
  exported them. Without `--manifest-sha256` the `MANIFEST` is checked against nothing outside the bundle, which the
  output says (`manifest_pinned no`). The bundle replays only the settings of the synthetic scale load; a session run with holds, sectors, a code bank, a special
  use area file, a sign-in file or the console's own profile has settings this form does not carry, and `export` refuses
  its `settings.txt` by line. The replay checks that the same bits come out of the same log on the machine that runs it.
  Whether they are the same on every CPU depends on floating point arithmetic giving the same result on each, which
  nothing in the code can promise by itself and which OA-REG-095 checks on two architectures.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entries PORTABILITY-SESSION-KINDS,
    PORTABILITY-UNSIGNED-BUNDLE and PORTABILITY-BUILD-ID). The first is the settings of a real session; the second is
    the signature, for which the node-network design of `docs/NODE_NETWORK.md` is the place; the third is that the
    build id names a commit and does not bind the bundle to an executable or its source.
  - **Tests.** `bundle_tests.rs`, `the_limits_of_a_bundle_are_the_logs_own_and_the_boundary_is_exact` (the limits as
    constants, and a file one byte over a limit refused while one at the limit is read).
- **OA-REG-095** The portability drill, the `portability` jobs of `.github/workflows/after-land.yml`. On an x86-64 runner of
  ubuntu-24.04 the synthetic scale load (500 aircraft, 10 s of warm-up, 60 s measured, scope drawn) is run with
  `regional-scale-load --recovery DIR --keep --render` and exported, and the bundle is verified and replayed there. The
  bundle is then verified and replayed, by programs built on that machine from the same commit, on an aarch64 runner
  (ubuntu-24.04-arm) and on a second x86-64 image (ubuntu-22.04). `.github/scripts/check_portability.py` fails the job
  when a runner's replay did not match, or its record count, state digest or pixel digest is not the export receipt's, or
  a runner printed none, or the export receipt's record count is not 70 or its pixel digest is zero, or a replay does not
  say `manifest_pinned yes` and `build_policy own` with the receipt's build id. A last job, `portability`, names the three
  runners and fails unless the export and replay jobs both passed, so a runner that does not run cannot pass the drill.
  The pin the other runners use comes from the same artifact as the bundle, so the drill proves that the same bits come
  out on each CPU and not that the bundle is authentic.
  The load is the repository's synthetic one; no FAA data goes to CI. Each runner's digests are
  in its job summary. The drill checks one load of 70 receipt cutoffs, which is not every code path the session has, so a
  pass is a pass for the paths that load reaches.
  - **Tests.** `.github/scripts/test_check_portability.py` (a matching set passes; a different digest, a different
    count, a runner that printed nothing, a replay that did not match, an unpinned manifest, a foreign build and another
    build id each fail naming the runner and the field; a receipt of another count or with a zero pixel digest is an
    error), run in the `check` job beside the workflow pin test.
- **OA-REG-097** The whole NAS on one machine, in real time, with every safety net that can run without flight plans
  switched on (row w2-39, phase 1). `regional-scale-load --whole-nas --clip FILE` runs a recorded ADS-B clip through the
  regional runtime with the scope drawn on every one-second update at 1920 by 1080 over the continental US (1,600 NM
  range) and these nets on: conflict alert, terrain warning, the conflict probe, the parallel-final monitor, the Mode C
  intruder alert, route conformance and the level bust alert. Per update it records the time of the feed (reading and
  normalizing that second's reports) and of the step, the time in each stage of the step (the stage clock of
  OA-REG-070), and the peak resident memory, and it counts what each net evaluated. The report gives p50, p95, p99 and
  the maximum of the whole update, of the feed, of the step and of each stage, and a table of the nets with what each
  evaluated and what it ran on. With `--gate` the program exits 1 when the p99 of the whole update is over 500 ms, any
  update is over 1,000 ms (the time of one second with a margin of two at the 99th percentile, set by the project), a net
  that can look at a track evaluated none, or the scope was not drawn on every update. The `whole-nas` job of
  `.github/workflows/after-land.yml` runs it on the pinned real recorded hour (`validation/real-hour/PIN`) on the 4-core
  `ubuntu-24.04` runner and also fails when the peak resident memory is over `whole_nas_memory_limit_kib` of that file
  (112,000 KiB: the measured peak of 104,408 KiB times 56000/52544, rounded up to the next 1,000, the rule of the
  one-region limit `memory_limit_kib`, 55,000 KiB, which the one-region checks keep; approved by Connor Avila,
  7 December 2026). A missing key fails the check, and the one-region key is not a stand-in for it.
  - **Adaptation.** CI is public, so the run uses the repository's synthetic adaptation and built-in settings and no
    FAA-derived file (CIFP, the minimum-altitude chart, NASR). Conflict alert runs on its built-in development settings.
    Terrain warning runs on a flat 500 ft synthetic terrain over a 40 to 42 N, 88 to 86 W box with one pressure station.
    The parallel-final monitor runs on eight pairs at four fictional airports (SYN1 to SYN4, 3,000 m runways 2,400 m
    apart) placed under four busy approach areas so that recorded traffic reaches them; they are not any airport's
    runways. The Mode C limits (60 s, 1,000 ft base, 5,000 m, 1,000 ft) and the route limits (5 km, 3 updates to raise,
    3 to end, 256 flights an update) are made up for the measurement. The report prints which of these each net ran on.
  - **Flight plans from recorded SFDPS (row w2-51).** `--sfdps FILE` (repeatable) streams recorded SFDPS beside the clip
    through the importer's normalizer (OA-RPL-002), as the plain `--clip` run does. Only the flights of the run's own
    centre are kept (ZJX on a real snapshot, ZAU on the synthetic adaptation) and are given the runtime's code; a feed-state
    row passes unchanged. The runtime joins a track to a flight as OA-REG-002 says, on the positive full aircraft address,
    keeping every claimant; no join by callsign is added. The conflict probe (OA-REG-073) and route conformance
    (OA-FLT-062) then see the plans, and the report writes, from what the feed carried: plans read (distinct flights with
    an event), plans that carry a Mode S address (the most that can join), plans joined to a track (an address a track of
    the feed carries too), plans with no track, tracks (aircraft with a position report) and tracks with no plan, and the
    flight, route and handoff events. The tracks of this count are the aircraft the feed reported, not the tracker's
    confirmed table. A net's `missing` text no longer says there were no plans once a plan was read. The SFDPS files stay
    local (FAA data); CI runs the counts and the centre filter on small synthetic fixtures only. Tests:
    `whole_nas_plans.rs` (the counts by the address join, a plan with no address, no plans) and `whole_nas.rs` (the centre
    filter and recode; the report and the nets' text with and without plans).
  - **Measured, 10 December 2026, 15:00 to 16:00 UTC (row w2-51).** The ZJX adsb.lol cut of that day with the SFDPS capture
    of that day (`--receive-window 1796914800,1796918400`, the real ZJX snapshot, one run not paced; the files stay local):
    - plans read 1,284; with a Mode S address 509 (39.6 per cent: only 13,227 of the hour's SFDPS events from all
      centres were address events); joined to a track 475 (93.3 per cent of those with an address); plans with no track
      809; tracks 2,254, with no plan 1,780 (overflights and aircraft of other centres' plans, and every plan with no
      address).
    - conflict probe: 720 cycles, 275 active flights, **0 flights probed, 0 pairs**. Route conformance: judged against a
      route 250 of 442,921 evaluations, tracks with no flight 442,671. Level bust: 1,344 track-updates held to an
      assigned altitude. Mode C intruder alert: 871,196 target-updates controlled, 2,803,497 untracked.
    - The route events of the SFDPS adapter are 0, and so were its handoff events until the handoff mapping below (the
      recorder's hour carried 484,419 flight events for ZJX: plan, identity, address and altitude operations only). A
      probe that probes no flight is therefore not a units or route-parse fault: no route reaches the runtime from SFDPS.
    - **Where the "judged" routes came from: nowhere.** The count is of track-updates of a flight put to the route
      check (`CutoffWork.judged` is counted for every flight sent to the check, whatever it answers). With no route held
      the check answers "no route" for each and judges nothing. The report now says "put to the route check ... (one whose
      flight holds no route is not judged)", and says, when plans were read and no route reached the runtime, that no flight
      holds a route. The 250 of the first run and the 266 of the re-run (318 active flights) are of this kind.
  - **Handoffs from SFDPS (row w2-51).** The SFDPS handoff is the element `flight/enRoute/boundaryCrossings/handoff` of the
    publication (its event, transferring, receiving and accepting units; OA-FLT-010, OA-FLT-018), decoded by `oa-fixm`
    and made an operation by `oa-flight-sfdps`. Before this change none of them reached the flight table: the
    normalizer checked a handoff unit as plain padded text, which a unit code with a sector code behind it (`ZJX` and `05`
    in eight bytes, a zero between the parts) is not, so every acceptance and take-control was refused, and the whole row
    with it; an offer and an update were unsupported. Every handoff event now maps to the feed's own handoff operation
    (OA-FLT-088), with the transferring unit where the message names one and the receiving or accepting unit, checked as
    the controlling unit is (a unit code and a sector code); a requested altitude has no normalized form: it stays unsupported and counted per kind in
    `sfdps_unsupported_operations`, but no longer refuses its row (ours, OA-FLT-073: the row's filed-route item carries the
    simple requested altitude, and a row refused whole lost its route text).
  - **The SFDPS route reaches the runtime (row w2-51, OA-FLT-073).** The route of flight is the element
    `agreed/route@nasRouteText` (for example `KMSP./.STL.J151.GETME..VLKNN..MGMRY..ACORI..BULZI.Q81.NICKI..PLYER.TYNEE4.KRSW/1626`),
    decoded by `oa-fixm`. In the hour 729 of the 1,306 ZJX plans carry one (1,259 rows, 977 distinct texts; the longest is
    305 bytes). The SFDPS adapter now makes each of them a filed-route item of the Route source after the row's flight
    operations, keyed by the GUFI alone and carrying the plan's simple requested altitude; the runtime finds the flight's
    own full key in its table, resolves the text by `oa_airspace::shell::nas_route` against the national route reference
    (OA-FLT-073) and commits a route revision or counts the refusal. The 977 distinct texts, at 35,000 ft, against the
    route reference of the NASR cycle of 29 October 2026 (8.7 MB): **361 convert**; refused, by the first element's reason:
    180 airway flown against its coded direction, 150 unknown point, 89 discontinuity (a gap or dogleg in the airway), 57
    ambiguous point (two candidates equally near and 1 NM or more apart), 53 unsupported procedure, 29 model, 22 no points
    between the airports, 13 radial-distance fix with no magnetic variation, 12 capacity, 9 unknown airway, 2 malformed
    element. The 29 "model" are radial-distance fixes whose navaid's scope text does not fit the 12-byte route label
    (`FL/GAINESVILLE`: 14 bytes with a space): a limit of the converted-route record, not a label rule to loosen, since
    the record carries the scope.
  - **Measured with the route attached, 10 December 2026, 15:00 to 16:00 UTC (row w2-51).** The same run as above with the
    route reference snapshot and its variations file. A row holding a requested altitude no longer refuses the whole row
    (it did, and lost its route text with it): plans read 1,304, with a Mode S address 586, joined to a track 516; plans
    with a route text 723, 516 of them joined. 1,022 route texts of flights with an aircraft address were put to the
    resolver (a further 221 are for flights with no Mode S address yet and 1 for a GUFI the table does not hold: quarantined
    and counted), **338 resolved**, 684 refused (airway against its direction 222, unknown point 178, discontinuity 93,
    ambiguous point 76, unsupported procedure 67, model 18, radial-distance fix with no variation 11, unknown airway 11,
    capacity 7, no points between the airports 1). The level was the plan's requested altitude for 86 texts and the
    flight's assigned altitude for 936. Route conformance put 260 track-updates of a flight to the check and **judged 17
    against a route** (17 no alert, 0 off route, 0 alerts); the others of the 260 were not judged: one point 31, before the
    first point 35, past the last point 3, gap too long 11, and the rest reached no route. The conflict probe probed 0
    flights and 0 pairs of 308 active flights. The runtime's own association of a track to a flight takes a plan that is
    active or departed, with a callsign the track corroborates and a flight message newer than the tracker's drop time; few
    track-updates pass it, and a flight that is active was most likely filed before the hour began, so a store that is empty
    at 15:00 does not hold its route (not measured). A run begun 25 minutes earlier (14:35, 85 minutes; the importer's day
    cap leaves no more) put 627 track-updates to the check and judged none (477 of 1,487 texts resolved; made before the
    requested-altitude change).
    - **The same hour with flight liveness and the derived active leg (12 December 2026, row w2-51).** The counters are in
      the run report, kept (distinct flights by Mode S address over the hour): one plan claimant 478, matched on callsign and
      centre 470, **with a flight message fresh within the drop time 122**, corroborated (active or departed plan) 121; of
      the 116 active flights, 40 hold a route; none has a cursor from the source and **16 have one derived from the track**,
      and **0 were probed** (0 pairs). Route conformance put 365 track-updates of a flight to the check and judged 36
      against a route (36 no alert, 0 off route, 0 alerts raised, none ended; not judged: before first point 41, past last
      point 8, one point 37, gap too long 11, doubtful 1). Resolved route texts 368 of 1,022. So the 120 s lease, not the
      match, is still the gate (470 matched to 122 fresh); liveness operations did not lift it as the TH cadence predicted
      (cause found below).
      - **Diagnosis, same hour, counters in the run report.** 100,669 liveness operations reached the session: 95,647
        applied, 5,022 restated, 0 refused by the table, the adapter or the quarantine. Receipt minus source time of
        every one: p50 64.7 s, p95 67.7 s, max 69.6 s (the SFDPS source times of this recording lag their receipts by about
        65 s, steadily). The lease reads the same ledger the liveness operation refreshes
        (`known_flights.last_consumed_receipt_ns`, set on an applied operation whose source is within the tracker's drop
        time of its receipt), so there is no wrong-clock defect. But the whole-NAS run's tracker drops a silent track after
        60 s (`oa-track-core` `DROP_AFTER_NS`; the 120 s is the archived-hour timing profile, `RECORDED_HOUR_DROP_AFTER_NS`,
        which this run does not use), and 65 s is over 60 s: only 520 of the 95,647 applied operations renewed the lease.
        Of the 470 matched flights every one has applied liveness, 312 have no lease renewal at all, and the longest gap
        between renewing receipts of a flight is p50 457 s, p95 1,179 s. A drop time of 120 s would let every applied
        operation of the hour renew (the oldest is 69.6 s). The drop time is not changed here: it needs a decision.
      - **The probe's answer to the 16 flights with a derived leg.** First horizon, pairs of flight and answer over all
        cycles: unavailable for a stale track (older than 5 s at the cycle) 15; available but degraded 12 (degraded by an
        owner not known or a clearance not valid or not supported, not by the leg); route has no end 1; infeasible
        altitude window 1; ambiguous active leg 1. The probe takes a sample only when it is available, not degraded
        (`horizon_sample_ok`), so the 12 are left out of the probe too: 0 probed. Not changed here.
    - **The check on real routes, by the join on the Mode S address (a local probe, not the runtime's association).** All
      15,302 route texts of flights with an address were resolved with the same resolver (6,586 resolved). Every track update
      of the hour was fed to the route conformance library with the made-up limits (5 km, 3 updates to raise, 3 to end, 60 s,
      position radius taken as 100 m) against the route of the flight with that address whose last flight message is the
      latest: 418 flights held a route and had a track; 61,916 updates against a held route, of which 21,146 judged (15,246
      no alert, 5,900 off route) and 40,770 not judged (past the last point 23,509, fewer than two points 10,609, before the
      first point 6,621, gap too long 27, duplicate time 4); **116 of the 278 flights with a judged update raised the alert**
      (67 ended cleared, 36 on a route change). The distance of the judged updates from the route: 1,013 m at the median,
      19.5 km at the 90th percentile, 199 km at the 99th, 472 km at most. Joining every plan the address ever had, not the
      latest, gave 121 of 282 flights and a 99th percentile of 223 km: the stale plans of an address are a cause of the
      far ones, and the join here is still crude. The farthest fourteen were listed with their text and the track
      position: the largest are two-point routes or old plans (a text stamped hours before) of aircraft far from them,
      and the arrivals at KMCO are 80 to 140 km off their route at the point the probe last saw them; no fault of the
      resolved routes was found, and none of the alerts was checked against the track. The share is a property of the
      stand-in limits, of routes held back to their last named fix and of the join, not a measurement of how well flights
      follow their routes.
  - **The chain from a plan to a judged track-update (row w2-51, finding, measured at 12c378c, the same hour).** Each
    step is the one count the step before it leaves, as the report and a local probe give them. Plans read 1,304; with a
    Mode S address 586; joined to a track 516; plans carrying a route text 723 (516 of them joined); route texts put to the
    resolver 1,022 (of flights with an address), **368 resolved** (the first measurement here resolved 338: a text whose first
    and last names are both procedures the snapshot lacks is now resolved between them, OA-FLT-073); flights that hold a
    resolved route and have a track of the hour, by the address join of the local probe, 466. In the runtime, by distinct
    track address: exactly one claimant of the address 478; its callsign on the newest report equal to the plan's, in the
    runtime's centre 470 ("matched"); of those, with a flight message newer than the tracker's drop time (120 s) **84**
    ("fresh"; 386 are matched and stale); with the plan active or departed and not sharing its key **83**
    ("corroborated"). The conflict probe's 308 "active flights" is a sum over its 720 cycles, so it is 308 flight-cycles
    and not flights; with the coordinate point converted (below) they stop at: no route revision for the full key 215
    (55 flights), no active leg 57 (24 flights; `ActiveLegUnknown`, no cursor), track older than 5 s 36 (20 flights;
    `StaleTrack`), so **0 probed**; route conformance put 260 track-updates to the check and **judged 17**.
    - **The gate is the freshness lease, and it is deliberate.** A flight's last consumed message refreshes only when it
      changes the flight table (`Outcome::Applied`); a restatement of what the table holds does not (OA-REG-002, tests
      `stale_same_value_flight_restatement_cannot_refresh_identity_lease` and
      `flight_lease_uses_raw_receipt_at_the_120_second_freshness_boundary`). SFDPS restates a plan on most of its
      messages without changing it, so a flight that does not change its plan for two minutes is stale to the runtime
      although the feed still reports it every 11 s (the interval study below). Nothing here is changed.
    - **What SFDPS sends to keep a flight alive (measured, not built; row w2-51).** In the same hour the capture holds 24
      message kinds (`flight@source`); the per-flight position report `TH` is 1,227,075 of the hour's rows. For the 1,193
      ZJX flights that are active in the hour, a `TH` row comes every 11.0 s at the median of all gaps (95th percentile
      34.5 s, 250,852 gaps, 263 of them over 120 s, longest 2,619 s); per flight the median gap is 11.4 s at its median
      and 24.0 s at its 95th percentile. The plan-bearing kinds the plan changes on come every 100 to 1,700 s (`HZ` 116 s,
      `HP` 283 s, `AH` 186 s, `OH` 207 s, `HX` 232 s at the median). The adapter drops no `TH` row: each makes the plan,
      departure, altitude, owner and identity operations, all restatements of what the table holds (1,204,361 plan
      operations in the hour), which is why none refreshes the lease; the position of a `TH` row is not mapped to an event
      (`sfdps_positions_unmapped`). Of consecutive `TH` rows of a flight 96.8 per cent carry a later message time, 3.2
      per cent an earlier one (out of order) and 10 an equal one. Sampled every 60 s, 83.6 per cent of the flights seen
      so far (44,317 of 52,989) had a `TH` row in the 120 s before, against 85.0 per cent with any row.
    - **A defect found and fixed with this measurement.** `trajectory_points` refused a route that holds a
      coordinate point (`RouteSource::Coordinate`: a latitude and longitude, or a radial and distance, OA-FLT-073) with
      "converted route has an unknown source code": 46 flight-cycles (14 flights) of the 308 stopped there. A
      coordinate point now converts as an explicit direct (the DF path term a direct connector carries); test
      `a_route_with_a_coordinate_point_converts_to_trajectory_points_as_a_direct`.
    - **The 221 route texts quarantined for "flight with no aircraft address"** are 2,472 route events of 1,239 flights
      whose table row never held an address in the hour (none gained one before its end, so a later row does not
      recover them). The route is keyed by the GUFI's flight, as designed; the rule is a different one, the flight
      table's full key (`FlightKey`: GUFI, address, centre, plan id) cannot be built without an address in 1 to
      0x00ffffff, and the route store keys revisions by the full key. The text itself carries no address. (Row w2-75,
      OA-FLT-084: a plan with no address is now keyed with address 0, a plan of its own, so its route is stored; an
      anonymous address, above 24 bits, is still refused. The probe's issue is made under the track's address.)
  - **The route texts the translator refused, and what the reading fixes gave (row w2-51, 12 December 2026, 15:30 to 16:30 UTC, ZJX; against 759d47a).** Of 1,371 texts put to the resolver, 452 resolved and 919 were refused. Read against the NASR cycle of 29 October 2026, four causes of ours made most of the refusals: an airway flown against its NASR order was refused whatever its altitudes held (255 refusals), a `DOGLEG` flag (a turn point, on every leg of a Q or T route between two turns) was read as a gap in the airway (121), an airway named straight after an airway (`A.Q75.B.Q103.C`) was refused as an unknown airway, and a fix with a radial and distance of five letters (`REFER090010`) was read as a latitude and longitude and refused as an unknown point (also dropped as a SID name when it ended the route). A fifth, an airport with no ICAO region code (a Bahamian or Canadian airport as an end of the route), refused 58 texts as a malformed model. With these (OA-FLT-073, OA-RTE-003) 823 texts resolve and 548 are refused: airway does not contain point 3, altitude below the minimum enroute altitude 8, ambiguous point 121, capacity 28, no points between the airports 7, radial-distance fix with no magnetic variation 121 (a radial from a fix, which NASR gives no variation), unknown airway 2, unknown point 167 (airways and fixes of other FIRs that NASR does not hold, and SIDs and STARs of airports outside the area when something else fails too), unsupported procedure 91. Probe, same hour (759d47a to this change): flights probed 2,370 to 2,860 flight-cycles and 56 to 64 distinct flights, pairs probed 7 to 11, conflicts 2 to 3, airspace alerts 1,467 to 3,377 (predicted 223 to 1,104, schedule unknown 488 to 1,098, unresolved 752 to 1,169). Flight-cycles left out: no route resolved 26,314 to 26,619 (of which `GPS MEA cannot be applied without aircraft equipment evidence` 586 to 11,537, and `NoAvailableEvidence` 25,360 to 13,537), no trajectory 9,782 to 8,987 (`ActiveLegUnknown` 6,611 to 5,806, `RouteHasNoEnd` 2,258 to 2,310). So the routes that now resolve are mostly Q and T routes, each with a GPS MEA, and the next gate for them is the aircraft equipment evidence. The whole-NAS gate did not pass with them, and what it was is below (14 and 15 December 2026: the same hour and inputs, `--whole-nas --gate` with the route-reference snapshot, the terrain manifest of 13 December, the SFDPS file of 15:13 and the window 15:30 to 16:30; main at 9c016cf against this branch, alternating, one run at a time on a laptop with a load average of 10 to 18 on 8 cores). At the top CPU weight (the weight the pregate tests run at), update p99: main 347.3 and 333.0 ms (pass); the branch before the memo below 501.9 ms, longest update 1,024.7 ms (fail); with the memo 307.3 and 341.1 ms (pass); with the memo and the probe change 265.8 ms, longest 437.1 ms (pass). At the default weight under the same load main itself failed (534.5 ms) and the branch with the memo gave 524.1 ms (fail) and 471.7 ms (pass): the limit is a property of the machine's load as much as of the code, so the figures that compare are those at one weight. The cause was the route resolution: `apply events` p99 was 302.0 ms on the branch against 167.8 and 159.4 on main (more texts resolve, and a text that resolves is read again at every prefix and drop retry, each read scanning the 93,805 points of the reference for each name, about 1.5 ms a scan, 30 to 90 ms a text). The fix is the memo of a resolution (`MemoScope`: what a resolution has looked up in the model is remembered until the outermost resolution ends): `apply events` p99 122.7 and 131.1 ms, below main's, and CPU time of the run 614 and 682 s against 820 s without it and 702 and 657 s on main. It changes no output: the safety digest, the frames digest, the terrain digest and every count of the whole-NAS report are the same with and without it (frames c4bc567a...), and the 21,621 resolutions of the 17,770 distinct route texts of the hour's SFDPS file (each at 35,000 ft, every sixth also at 9,000 ft, every twentieth with no level; 14,074 resolve) print byte for byte the same result with and without it (2.1 GB compared; CPU time 473 s with the memo, 958 s without). The probe was the other stage that cost more with more resolved routes (flights probed 803 to 956 flight-cycles, pairs probed 1 to 2, probe alerts 418 to 923; `conflict probe` p99 126.9 and 127.9 ms on main, 144.7 and 155.2 ms on the branch); 98 per cent of its time was the distance of a sample to the nearest edge of a volume, which is now asked as far as it is needed (see the cost of the airspace query above): 11.1 ms. Peak RSS 290,884 KiB on main, 291,364 on the branch and 291,880 with the probe change. The refusals this leaves that the row's next step names: unsupported procedure 91 (a STAR or SID transition the snapshot has no procedure for) and capacity 28 of the 548; neither is changed here. The probe counts of 759d47a to this change given above (flights probed 2,370 to 2,860 flight-cycles, pairs probed 7 to 11) were not reproduced by these runs, which give 803 to 956 flight-cycles and 1 to 2 pairs on the same hour; the configuration of that earlier run is not recorded.
  - **Procedures expanded from the CIFP (row w2-76, OA-RTE-014, OA-RTE-015; 12 December 2026, 15:30 to 16:30 UTC, ZJX, whole NAS with `--sfdps`, `--gate`).** The route reference snapshot kept the SIDs and STARs of the
    area's airports only (632 procedures of 4,625 in the CIFP); a text that named a procedure of any other airport was
    refused as an unsupported procedure or dropped, and a CIFP route with a vector, course or intercept leg or an altitude
    description the converter did not decode was refused whole (154 of 210 SID routes and 248 of 435 STAR routes of the old
    snapshot). The snapshot now holds every SID and STAR (11.2 MB, 4,625 procedures, 21,593 routes), the converter turns
    every CIFP leg kind into a point or none (OA-RTE-015) and the resolver expands the common route with the transition the
    neighbouring element names, the runway transition only when the runway is known (the resolver is given no runway here, so
    each SID and STAR says in its `procedure_notes` that the runway transition is left out). Main (dd342f2) and this branch on the same
    invocation, the same clip, SFDPS file and receive window, 1,675 texts put to the resolver: resolved 1,001 to 1,209,
    refused 674 to 466; unsupported procedure 100 to 0, ambiguous point 134 to 44, unknown point 178 to 136, capacity 34 to
    50 (routes that now run on past the 32 steps or 256 points), airway does not contain point 3 to 4, MEA 11 to 14, unknown
    airway 2 to 6. Over the 17,770 distinct texts of the whole SFDPS file at 35,000 ft, the only texts that resolved on main and are refused here are 15 that now run past the capacity. The 154 agreeing plans of the code
    join (OA-FLT-084) that the position check never confirmed are 92 now (373 of 465 confirmed at some cutoff, from 311;
    track-cutoffs confirmed 256,381 of 478,362, from 175,804); the 117 whose most frequent outcome was "far from the
    airports" are 70, and "outside the corridor" 14 to 4. The 92 that remain: far from the airports 70 (no route resolved
    and over 30 NM from the airport, 575 of the 1,413 live plans having no route text), level not the plan's 8, no route or
    airport 7, plan not fresh 3, outside the corridor 4. Update p99 183.20 ms on main and 182.49 ms here (gate 500 ms; max
    424.27 and 409.88 ms), peak resident 292,636 and 296,112 KiB, safety digest and terrain digest unchanged; the frames
    digest moves (c2d0896b to dd5f9738) because more plans have a route to draw. Only for this hour: the CIFP of the
    cycle effective on 12 December (2612, 26 November) is not held, so the NASR and CIFP of 29 October 2026 (2611) were read;
    a SID or STAR revised in 2612 and filed under its new revision is refused by name (the 17,770 distinct texts of the file met none).
    **A vector leg and the corridor.** A leg that makes no point leaves no position; the route's polyline joins the point
    before it to the point after it with one straight segment like any consecutive pair, and the position check and
    conformance hold the track to 10 NM of that segment. A track that is vectored off the straight line by more than 10 NM
    is outside the corridor, so it is unconfirmed by the check and may be reported as off route; the trajectory reads the
    unjoined point as a vectors gap and gives no ETA or profile across it.
  - **Conformance in a segment after vectors (row w2-77, OA-FLT-085, OA-RTE-016; same hour and invocation as the row before, 32b4c52 and this branch).** A point that follows an open or vector leg is marked in the converted route (`connected` 2), route conformance gives no lateral judgement from the segment's start until the track has passed its end point and is back within the limit of the route there (reason `in a segment after vectors`, counted apart from every other reason), and the active leg has none there. Over the hour both runs give the same: judged 13,023 (no alert 12,724, off route 299), alerts raised 17, ended cleared 7, route changed 2; of the 637 converted routes held at the end none holds such a segment (the SIDs and STARs the texts name carry their vector legs at the runway transition, which is left out, or at the end of the route), so no update was in one and the count of the 17 alerts does not move. The 17 were noted (track, distance, route) and none lies on a flagged segment. Update p99 174.29 ms on 32b4c52 (row w2-76's run) and 174.15 ms here (gate 500), peak resident 295,596 and 295,764 KiB; safety digest b1181ac0 unchanged. The nuisance this row closes is therefore not measurable in this hour; the tests show it.
  - **Beacon join (row w2-51, finding, ours; made by row w2-74, OA-FLT-083).** The finding below stood until row w2-74,
    which joins by assigned beacon code under the rules and with the measurement of OA-FLT-083. The full address stays the
    first join (OA-REG-002); the code join adds a plan held, and a plan drawn only where the position check of OA-FLT-084
    confirms it. As first found: no join of a plan to a
    track by assigned beacon code was made for 0.1.0.
    Of the 719 ZJX plans with no Mode S address, 120 carry an assigned beacon code (`enRoute/beaconCodeAssignment`),
    and 115 of those match a squawk seen in the hour (read as four octal digits; 81 match exactly one aircraft, and
    the beacon read as the plain number matches 36). The 115 is a ceiling: the squawk set is the whole hour of the
    clip with no time or position check, and a code is reused by many flights. OA-REG-002 keeps the full address as
    the only join.
  - **A windowed read ends late, an unwindowed one does not (row w2-51, finding).** A paced run of the first 120 s of the hour
    with `--receive-window 1796914800,1796914920` missed three deadlines, seconds 117 to 119, by about 54 s each, with the
    step at 40 ms: the time was in the feed. The importer merges its streams in time order and skips a window's suffix
    as it skips its prefix, so the last seconds of a window most likely wait for the scan of the rest of the SFDPS file (the
    scan itself was not timed). The same 120 s paced with no window (the clip alone, as the paced day run takes it)
    missed no deadline, margin at least 723 ms.
  - **One-times pace on a real adaptation (row w2-66).** `--pace` makes each update wait for its own second on the wall
    clock (the first update of the clip is second zero), `--snapshot FILE` builds the runtime from an adaptation snapshot
    of the area (centre code `ZJX1`, the Jacksonville Center view at 330 NM) with the parallel pairs read from that
    snapshot's own landing thresholds (every airport and runway number with both an L and an R threshold, at most eight,
    a pair the monitor refuses being left out and named on the error stream; the pair values are the development ones
    above), and `--hourly FILE` appends one line per hour of updates as the run goes. An update's margin is the second
    less how late it began and its step; a negative margin is a missed deadline, the report gives its spread and the
    count, and `--gate` fails on any. A missed update is also said on the error stream at once (`MISSED DEADLINE`).
    `--record DIR` (an existing directory) appends `hourly.tsv`, `updates.csv` and, when paced, `margins.csv` as the
    run goes, each full hour of updates and the rest at the end, so a stopped run loses at most an hour. `--daily` is
    the report mode of the daily replay: a net that could not do its work is written `NOT RUN` with its reason (no
    terrain for the area, development CA settings, no flight plans) in the report and in `not-run.txt`, and the run
    still completes; only a missed deadline or a scope not drawn on every update fails it. `--gate` is unchanged.
    Without these options nothing changes.
  - **Commands through the day (row w2-66).** `--commands DIR` (an existing directory; needs `--pace` and `--record`)
    puts every cutoff through the session's file-backed input log, as the console does, and delivers one command every
    ten seconds of the run, rotating through the query (the list of holds), a refused entry, a display-only tool entry
    and an audited entry, at an instant drawn from `--command-seed` inside its ten seconds and recorded in
    `commands.csv`. Each command goes through the console's own parser and logged inputs and is timed as the input
    response is (OA-REG-080): from its delivery instant to the changed pixels, then the console's copy toward the
    display and the bound of one refresh, which is not measured. No command changes a track or an alert: the audited
    entry names two addresses that are in no feed and is refused and recorded on the entry audit chain, and the
    display-only entry draws a line that is cleared before the next. An accepted audited command that changes an
    output is not run, so its response is not measured, and the report says so. The run's response part fails when any
    command was not seen or any kind's first display, for an audited command the recording mark below, has a screen
    time at the 95th percentile of 250 ms or over, or an audited command's acceptance has one of 2,000 ms or over. The
    2,000 ms is a limit of ours, not the standard's: the fsync of the audit file measured on the development laptop
    under load had a 95th percentile of 187 to 690 ms, and it leaves that more than two times over. An audited command
    whose audit record is not yet on disk is shown at once as recording (`COMMAND n RECORDING, NOT YET ACCEPTED`),
    and as its result (accepted or refused) only once the record is on disk; nothing reads as accepted before it
    is. A command still recording after 10 seconds, a figure of ours, is shown as `RECORDING LATE, OVER 10 S, NOT
    ACCEPTED`, so an operator is never left with a silent pending command; a record whose sync failed is shown as not
    recorded. Acceptance is the time from delivery to the row that says the record is on disk, with the copy and the
    flip bound of the first display; the report gives both figures, and the hazard HZ-EVIDENCE-001 (loss of the
    recorded input) is the one the durability of the record belongs to (OA-REG-078). The log is written as
    Several consecutive days are one session: `--then FILE` (repeatable) names the clips of the later days, which are read
    with the first as one stream, so there is one runtime, one clock that runs on across each midnight, one input log, one
    command schedule and one entry audit chain from the first day to the last, with no reset at a seam. The caps that
    bound the read of one day (bytes, frames, work and normalized events) are those of one day for each day given. The
    days must follow one another: the window each cut states in its `.source` file must start where the one before ends,
    and a gap or an overlap is refused, naming both clips, before anything is read. A run with commands reads the entry
    audit chain from its first record to the last the runtime wrote at the end, and the response part fails when it cannot
    be read, so a break or a second start anywhere in the chain is found.
    ten-minute gzip chunks compressed with `oa-deflate` and only the newest 13 chunks (two hours and the one being
    written) stay on disk, and the closed chunks together stay inside 40 GB of compressed bytes, the oldest
    deleted first, never the chunk being written, with the evidence of a deleted chunk going with it. No count of the
    log is of the whole log: a chunk ends at the cutoff after it has taken half the records or bytes one plain log
    file may hold, and the fill table shows no limit for the log's records and bytes. Only this measurement writes the
    rolling log; the console's own input log stays one plain log that replays from its start (OA-REG-076, OA-REG-077),
    and the bundle's `input.oalog` is that log. `input-log.tsv` records the
    compressed bytes written and the window on disk each hour.
    `--safety-digest` chains a digest of the tracks and every alert list of each frame (printed as `safety digest`);
    a run with commands and the same run without give the same digest, which a test checks.
  - **Files for the grader (row w2-66).** `--grade-files` (needs `--record DIR`) writes `tracks-HHHH.bin.gz`, one file
    for each hour of updates, compressed with `oa-deflate`: for every update a 16-byte header (update number,
    frame time in Unix ns, track count) and a 28-byte record for each live track (address, position in 1e-7 degree,
    altitude in feet, east and north velocity in millimetres a second, the tracker's flags), and `alerts.tsv`, a line
    for each conflict-alert episode the session closed and, at the end, each still open. Terrain, final-monitor and
    Mode C alerts are not in it yet. It changes no output of the run, which a test checks by the safety digest.
  - **The paced step does not wait on the disk (row w2-67).** A 72-hour run on 13 December missed one deadline: a
    step started 1,128 ms late, while it took 59 ms itself, during a spike of disk waits from builds on the same
    laptop. The run's record files (tracks, alerts, frames, the memory series, the hourly, updates, margins, commands
    and input-log lines with their listing of the log's chunks and sizing of the audit chain, and the missed-deadline
    and progress lines on stderr) are written by one writer thread of their own, which takes them, owned, from a queue
    of 64 writes; a full queue makes the step wait, nothing is dropped, and the first write that fails ends the run,
    as one on the step did. The input log's and its evidence's writes, chunk rolls and removals are made by the group
    commit's writer thread (OA-REG-078), in the order the step made them, so the bytes of the log, the evidence and
    the audit chain are those of the sequential form, which a test holds to the digests of the files from before the
    move. The writer's channel holds 1,024 items and at most ten seconds wait behind the one being synced; a write
    that fails there closes the log where it stands, with the records it could write and every later input counted as
    not logged, as one that failed on the step did. An audited command whose record is not on disk by the next cutoff
    is left shown as recording and is shown as accepted at a later second, so the step does not wait for it. A test
    stalls each of these operations for two seconds and requires that it ran off the step thread and that no update
    was left less than half its second. The record of an audited command itself is still appended to the entry audit
    chain by the step thread, which applies the command only when that append succeeded (LS-603).
  - **Frames have no stop (row w2-66).** The surveillance session and the MSAW service keep nothing per frame, so
    neither stops at a frame count (the stop at the 513th frame of the console profile is gone; a test steps the
    console profile through three hours and a minute of one-second frames, with the synthetic MSAW service
    attached, and checks the reserved bytes of every structure are the same at frame 1,000 and at the end).
    `max_frames` (512) is the length of the console's ring: the newest 512 frames stay as files and as manifest
    rows, and when a newer frame pushes one out its manifest row is appended to `frames.log` and its two files
    are removed. The manifest names the log with its SHA-256 and row count; a session of 512 frames or fewer
    writes no log and its manifest is as before. The native console has no limit on its length either: the
    1,800 s stop is gone, and the poll budget is a rate (3,000 charged passes in any 60 s window, against the
    2,400 the 25 ms wait allows), which a three-day run of charged passes never reaches.
  - **The journal is a window (row w2-66).** The operator journal keeps its newest 16 MiB in memory. When a row
    would not fit, whole rows from the front are appended to `operator-journal.log` beside the output, and the
    log followed by the window is the journal an unbounded one would hold, byte for byte (a test compares them,
    with digests filled in late). The window keeps every row from the earliest deferred digest not yet filled in,
    so a digest is always put in a row still in memory; if that leaves no room the entry is refused as at a full
    journal. A session that never fills the window writes no log and its operator.tsv and manifest are as before;
    otherwise operator.tsv holds the window and the manifest names the log with its SHA-256, rows and bytes.
  - **Where the harness lives (row w2-66).** The scale load, the whole-NAS replay, the input-response and nuisance
    measurements and the memory series are in `tools/oa-regional-measure`, which depends on this crate and is
    depended on by no program of it; `.github/scripts/check_product_dependencies.py` fails CI when a product
    program's dependency tree holds it, a crate under `validation/` or `fuzz/`, or a demo crate. The few items
    of the session it reaches are in `measure_access.rs`, built only with the `measure` feature that crate turns
    on. The file names in this section without a path (`whole_nas.rs`, `scale_clip.rs`, `whole_nas_frames.rs`,
    `scale_response*.rs`) are in that crate's `src/`.
  - **Memory series (row w2-66).** `--memory-series` (needs `--record DIR`) appends to `memory-series.tsv`, once every 60
    updates, one line for the process (`VmRSS`, `VmHWM`) and one for each structure the session itemises: the runtime's
    tables as `--memory` reads them, and what the run holds beside them (the per-update records, the command runner's
    display buffers and samples, the input log's compressors and digests, the grader files' buffers). The file is
    written as the run goes and nothing in the run grows with it. It changes no output of the run, which a test
    checks by the safety digest. A validation tool, `validation/oa-whole-memory-check`, links a counting allocator
    that adds the live heap to each sample and names the big buffers alive at the last one; it is a separate
    program, so the product binary carries no allocator hook.
  - **Without flight plans.** Flight plans do not exist in this phase, so the conflict probe runs its cycle over no
    flights and probes no pair, route conformance counts every track as having no flight, the Mode C alert has no
    controlled track and forms no pair, and the level bust alert has no assigned altitude to hold a track to and looks
    at none. The gate therefore asks the probe for its cycles and the nets that can look at a track for some tracks, and
    does not ask the level bust alert for any. A pass says that the nets cost what they cost when they look at every
    track; it says nothing about what the probe, route conformance and the Mode C pairs cost with plans.
  - **Measured.** `ci` run 47766586185 (main 5fa3632 plus this change), job `whole-nas`, 4 logical cores (AMD EPYC
    9V74), the real recorded hour of 17 November 2026, 21:00Z (3,601 updates, 4,505,161 reports, 7,264 live tracks at
    the median and 7,378 at most, 25,989,981 track-updates). Whole update 104.42 ms at p50, 108.15 at p95, 115.70 at
    p99 and 141.76 at most; the feed 9.76 / 10.41 / 11.77 / 29.26 ms; the step 94.62 / 98.29 / 104.49 / 130.09 ms.
    The largest stages of the step at p50 are the digest of the controls redraw (21.88 ms), declutter (13.15), conflict
    alert (9.31), tracker advance (8.34), surveillance events (7.48), MSAW (6.42) and the controls redraw raster (5.48);
    the conflict probe takes 0.00 ms and the final monitor with CRDA 0.85 ms. The p99 is 23% of the 500 ms limit and the
    maximum 14% of the 1,000 ms limit, so the hour of traffic took 376.9 s of wall time. Evaluations: conflict alert
    25,989,981 track-updates and 43,823,254 pairs; terrain warning 254,886 rows checked against terrain, of 25,265,090
    given (the other 25,010,204 are outside the synthetic box); probe 720 cycles over no flights; final monitor 62,421
    tracks on a final segment and 4,884 alerts at the fictional runways; Mode C 25,989,981 targets, no pair; route
    conformance 3,838,193 tracks with no flight; level bust 0; scope drawn on 3,601 of 3,601 updates. Peak resident
    memory 109,244 KiB (46,456 KiB after the first update), which is over the 55,000 KiB one-region limit of
    `validation/real-hour/PIN`, which the whole-NAS run no longer uses: it has its own limit,
    `whole_nas_memory_limit_kib` = 112,000 KiB (hazard-log entry WHOLE-NAS-MEMORY-LIMIT). Measured where the memory goes (a counting allocator with the
    resident pages of each large allocation read from `/proc/self/pagemap`, and `--memory`, which lists every
    structure): the process before the first update 21 MiB; the scope's two frames of 1,920 x 1,080 pixels 15.8 MiB
    (the pixels, and the cached background); the declutter's summed-area table 8.3 MiB; the altimeter-setting
    lookup caches 8.2 MiB; the tracker 20 MiB; the feed's read buffers about 8 MiB; the rest in structures under
    96 KiB. No third frame and no separate buffer for the controls redraw exist: the controls redraw draws into the
    one pixel buffer. Giving up the cached background draws every frame whole to the same pixels and took 6.9 MiB
    off the peak at 300 updates on the laptop (on the runner the peak of the hour went from 109,244 to 101,652 KiB),
    with no change in the raster stage's time; the console keeps the cache (`--keep-background-cache` keeps it in
    this run). What the tests hold is narrower than the recorded hour: two runtimes, one that kept the cache and one
    that gave it up, draw the same frame digests over 3 synthetic seconds, and again over 2 more after the scope's
    view is moved; and the chain of the frame digests of a 4-second synthetic run is the same with the cache kept and
    released. The comparison over 300 updates of the recorded hour was a local run and is not a test.
  - **Local run.** `--msaw-inputs MANIFEST` (an `OA-MSAW-INPUTS` manifest) puts the terrain warning on the data the
    manifest names in place of the synthetic terrain, for a run on a developer's machine: the data is FAA-derived and
    stays off CI and out of the repository. The runtime is built at the clip's first cutoff, so the manifest's METAR
    rows are admitted up to it (a file received a millisecond later is refused), and the report names what loaded
    (terrain, obstacle files with their records and the lines refused, the chart, the CIFP, METAR files) and, from
    that, what the net lacked, and gives the rows checked against terrain as a percentage of the rows given.
    The terrain warning judges a point only where terrain and an obstacle file both cover it (`floor_of`), so a
    manifest with terrain and no `DOF` row gives no row checked; a point over a one-degree cell no tile is held for
    has no floor (never sea level) and is counted as outside the terrain's coverage. The regional session also
    holds the configuration inside its envelope: at most 4096 alert and skip log entries and 128 open alerts
    (the shared alert rows of the scope), whatever a development configuration file sets.
    `--memory` reads every structure after each update and writes `memory.tsv` (and the largest mappings) into
    `--out DIR`; the peak resident memory is read before the probe that clones the runtime. `--memory` without `--out`
    in a whole-NAS run is refused (`regional-scale-load: --whole-nas --memory needs --out DIR, which receives
    memory.tsv`), and `--gate`, `--msaw-inputs` and `--keep-background-cache` without `--whole-nas` are refused
    (`regional-scale-load: --gate needs --whole-nas`, and alike). `--keep-background-cache` keeps the scope's cached
    background as the console does.
  - **Frames.** `--frames-dir DIR [--frames-every N]` (DIR must exist; N whole updates, default 2, 0 refused; both need
    `--whole-nas`, and `--frames-every` needs `--frames-dir`) saves the drawn scope frame after every Nth update as
    `frame-000000.ppm`, `frame-000001.ppm` and so on (binary P6, 1920 by 1080, 6,220,815 bytes each at the default size,
    written by the PPM writer of `oa-display`) and `frames.csv` (`frame,update,recording_time_utc,live_tracks,ca_alerts_open`,
    the time the recording's own, UTC to the second, the last the conflict alerts open at that update). The write comes
    after the update is measured and before the next feed's clock starts, so no update time holds it; the report adds one
    line, `frame files:`, with the count and the seconds spent writing. `--frames-view post` (default `operational`; it
    needs `--frames-dir`) saves instead a second picture for posting, drawn beside the run's own frame from the update's
    own tracks: 1920 by 1080 centred on 39 N 97 W at 850 NM (the smallest whole range that keeps the lower 48's
    extreme points 24 px inside every edge, derived in `whole_nas_frames.rs`), every track as its normal symbol, a ring
    in the alert colour round each aircraft in an open conflict alert, and no text, map or range ring. It is not an
    operational display; it comes from `build_symbols_not_operational_for_images` of `oa-display`, which the operator
    path does not call, and the run's frames, digests and report are the same with it. Without the options nothing is written and the
    report has no such line. `whole_nas_frames.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entries WHOLE-NAS-NO-PLANS,
    WHOLE-NAS-TERRAIN-COVERAGE, WHOLE-NAS-RUNWAY-ADAPTATION, WHOLE-NAS-ONE-HOUR and
    WHOLE-NAS-MEMORY-LIMIT). The probe, route conformance, the Mode
    C pairs and level bust need flight plans; terrain is flat and covers one box, with no airport areas (they need
    CIFP) and no minimum-altitude chart; no airport is monitored at its real runways; and one hour of one day on one
    kind of runner is one measurement; the memory is the process, two frames of pixels, the declutter table, the tracker and the lookup
    caches, and the whole-NAS limit (112,000 KiB) follows the measured peak, not a smaller design.
  - **Tests.** `whole_nas.rs` (the synthetic adaptation parses to eight pairs and the runtime starts on it; a run of
    12 updates draws every one, and every net that can look at a track does, with no pair probed, no route judged and no
    altitude held without a plan; the p99 limit is inclusive at 500 ms and the 99th percentile is of the whole update;
    the feed counts in the update and one update over 1,000 ms fails; each gated net with no evaluation fails by name and
    the level bust alert does not; a scope drawn on 19 of 20 updates fails; the stage table lists the stages that took
    time and the time outside them; the window and a failed feed), and, with the cache, the chain and the local run:
    the scope's background is exactly one frame of 4-byte pixels while kept and zero once released, read through the
    runtime, so that a release that does nothing or a flag read backwards fails; a runtime that gave up the cache
    after it was built draws the same frame digests as one that kept it, before and after the view moves; the frame
    chain equals sha256(sha256(0^32 || d1) || d2) for a known pair, differs when its order or a frame differs, and
    equals the chain of the digests of the frames a second runtime draws by hand; the report's `frames:` line text;
    a manifest with a METAR row loads at the clip's first cutoff and is refused a millisecond after it; the
    adaptation and `missing` text follow what loaded; each refused option is refused by name and accepted with its
    partner (`refuse_options`); the level bust memory is exactly zero without flight plans (no feed here gives a
    flight an assigned altitude, so a non-zero exact value is not tested); and, in `msaw_bridge.rs`, a stationary
    track is covered up to one circle radius from each of the four edges of the box and not beyond.
  - **Measured again with the memory fix, 12 December 2026, 15:00 to 16:00 UTC of 10 December (row w2-51).** The same
    ZJX cut, SFDPS capture and real snapshot as above (`--receive-window 1796914800,1796918400`, one run not paced, the
    files stay local), the head with the 90 s liveness bound and the route text in its batch's store: 3,600 updates,
    wall 355 s, peak resident 130,304 KiB (the real snapshot and the hour's plans are in it; the CI limits are on other
    inputs). The run's `--gate` reports `terrain warning (MSAW) made no evaluations` for this centre, as before: the
    terrain is a synthetic patch over Illinois.
    - plans read 1,304, with a Mode S address 586, joined to a track 516; with a route text 723; NAS route texts put to
      the resolver 1,022, resolved 368, refused 654.
    - association: one plan claimant 478, **matched 470**, **fresh within the drop time 468**, **corroborated 465**.
    - conflict probe: 720 cycles, active flights 463, holding a route 173, with a cursor derived from the track 131,
      **probed 0**, **pairs probed 0**. The answers of the 131: no end of route 74, stale track 130, no active leg
      5, infeasible altitude window 13, degraded 106.
    - route conformance: judged against a route 2,505 (no alert 2,505, off route 0), **alerts raised 0** of every kind
      (off route, ended cleared, ended route changed); not judged for no route 437,175.
    - liveness: reached the session 100,669, applied 95,647 of which **renewing the lease 95,647 and applied too old to
      renew 0**, unchanged 5,022, refused 0; receipt minus source time p50 64.7 s, p95 67.7 s, max 69.6 s. Of 470 matched
      flights none has no applied liveness or no lease renewal; the longest gap between renewing receipts of a flight p50
      108.8 s, p95 609.9 s, max 3,427 s.
    So no flight is lost to an old liveness stamp any more (the age limit, 90 s, is over the 69.6 s maximum); the probe
    still probes none, for the reasons the answers name and not for the lease.
  - **A route text is held in its batch, not in the event (row w2-39, row w2-10).** A filed route's text (up to 1,024
    bytes) or an active cursor's fix is kept once in the `RouteTexts` store of the receipt batch, and the event holds
    a `RouteTextRef` of 8 bytes (`at`, `len`), so `NormalizedEvent` is 448 bytes whatever the text. With the text in the
    event (the 1,024-byte field of the route lane) it was 1,168 bytes, and every batch of every cutoff paid for it:
    main at 4cb9604 measured 62,524 KiB at 10,000 aircraft against the 56,000 KiB limit (row w2-10) and 116,176 KiB on
    the whole-NAS hour against the 112,000 KiB limit (row w2-39). The same two commands, run here on the same machine
    for main and for this head: the 10,000-aircraft synthetic load 64,144 KiB on main and 55,724 KiB on the head, and the
    whole-NAS run on the local 2050 to 2200Z CONUS clip 118,920 KiB on main and 108,016 KiB on the head (the pinned CI
    asset is a release asset not read here; the head is 10,904 KiB, 9.2 %, under main on the same clip, and 8,420 KiB
    under on the synthetic load). Neither limit is changed. The wire is unchanged: the input log writes the length and
    the zero-padded 1,024-byte field as before (the codec test pins the bytes), and the `ROUTE` row of the normalized
    TSV is the same. Reading rows or frames with a store keeps the text there (`parse_event_line_into`,
    `push_event_with_text`); a row parsed without one names no text and is refused by the session as a route whose text
    is missing. The allocation check (`oa-whole-alloc-check --route-texts K`, K texts of the Route source in each
    second) counts no call at any site of the store or the batch: its store is reused with its capacity from second to
    second. The session's own staging of a text allocates, as it did before this change: with one text a second,
    `route_parse::token` makes 4 calls and `canonical_route_digest` 1 in that second, which are new sites for the list,
    so the CI run (`--synthetic 500 --warmup 40 --seconds 20`) has no route texts (default 0) and keeps the list as it
    is. That staging is a cost per route text, not per second: each filed route text costs 5 allocator calls in the
    second it arrives (4 at `route_parse::token`, 1 at `canonical_route_digest`), and a second with no route text
    costs none of them. Tests: `an_event_stays_at_its_size_whatever_the_length_of_a_route_text` (448 and 8 bytes),
    `the_route_text_store_keeps_texts_by_reference_and_keeps_its_capacity_when_cleared`,
    `a_filed_route_row_is_parsed_into_the_store_or_unattached`, and the input-log codec byte pins.
- **OA-REG-099** No step reads or decodes a terrain tile. The terrain warning's terrain tiles (one-degree 3DEP
  files named `USGS_1_nLLwWWW.tif`) are read once, at setup, by `Floors::prepare_terrain`, which `load_regional_data`
  calls after the clearance and airport areas are set: every tile file the terrain directory holds, the tiles the adapted
  areas reach first and then the rest, each group in order of cell, up to the tile budget (`max_terrain_tiles`, 64 by default), each reduced to its 0.002-degree cell grid and dropped. Only tiles that loaded count toward the budget: a void or
  unreadable tile holds no slot, so 64 good tiles and one corrupt one load all 64 good ones.
  A tile the adapted areas reach (a needed tile) is never lost to the budget: if it is refused (past the tile or
  resident-byte budget, or void) or cannot be read (corrupt, truncated), setup fails and the session does not start,
  with the file named (`tiles_needed_refused`). A tile no area reaches that is past the budget, void or unreadable is
  refused, named (`refused_tiles`, printed by the whole-NAS report, eight names and a count of the rest) and counted
  (`tiles_refused`, `terrain_budget_refused`, `tiles_void_refused`, `tiles_corrupt_refused`); it does not fail the
  start. An airport area or clearance area whose bounding box is wider than 20 degrees a side (20 is accepted) or is
  not finite cannot have its tiles named: setup fails and the session does not start, naming the area and why, where
  such an area was skipped before. A tile file under a subdirectory of the terrain directory or that is a symbolic link fails setup with the file
  named (the guard's walk follows a symlinked directory once and lists a symlinked file as a file, so the check is
  made here, on the walk's result, rather than left to it). After setup a
  lookup reads no file: a cell no tile was read for is no coverage, as a tile that is absent always was, and a
  `Floors` whose terrain was not read at setup fails the cycle with `terrain tiles were not read at setup` rather
  than read one. `FloorStats.tile_reads` counts the files opened and does not move after setup. The tiles the
  adapted airport areas and clearance areas reach by their bounding boxes that the directory lacks are named by `needed_tiles_missing` and counted in `tiles_needed_missing`, and the
  whole-NAS local report prints the count; they are reported, not refused, because a missing tile is no coverage, which
  the net already counts and publishes. A lookup in a step that lands on a tile refused at setup is counted in
  `terrain_budget_refused`, apart from `terrain_missing` (a tile the directory never held). The whole-NAS gate fails a
  run with a needed tile refused. The reduced terrain is held once and shared, not copied, by a checkpoint.
  The chart's raster blocks are built the same way, at setup, for the one-degree blocks a sector of interest reaches,
  and a block no sector paints is not held (every cell of it has no chart); a lookup builds nothing. A terrain lookup
  whose cells are not all inside the box of the blocks held is answered as no coverage without a look at any block,
  and a lookup stops at the first cell that is no coverage; the obstacle coverage check looks a cell up once however many
  of the five points of a circle fall in it; none of these changes what any lookup answers. The answers of
  the terrain warning (reports, open and closed alerts, skipped tracks and every count) are unchanged by all of this,
  and the whole-NAS report prints a digest chained over them (`terrain warning decisions`) when the same tiles are
  held. Decisions can change where the directory holds more tiles than the budget: eager loading at setup refuses
  the tiles past 64 in the order above, where loading on first touch could have used a tile that a later cycle needed
  and the budget had not yet reached (the real local manifest names 99 tiles, so 35 are refused and named in the
  report), and the laptop setup of the real hour grew from about 2 s to about 55 s for the 64 tiles read. Both are
  recorded as `WHOLE-NAS-TILE-BUDGET`. The loader is shared: every regional session reads its terrain tiles at start
  and holds up to 64 of them (about 32 MiB), and a bad needed tile fails the start, where before a bad tile failed
  the first cycle that touched it.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry WHOLE-NAS-TILE-BUDGET). Building the chart's
    raster blocks (`ChartRaster::new`) has no memory or time bound of its own: the blocks held are those a sector of
    interest reaches, bounded only by the chart. The CI `whole-nas` job runs flat synthetic terrain, so the eager tile
    load and the laptop figures above (431 ms for the step, about 245 MB resident and about 55 s of setup with the
    real tiles) are local measurements that CI does not reproduce.
  - **Tests.** `floors.rs` (a step reads no tile after setup, the read count does not move over lookups in, beside
    and far from the tile, and a file added after setup is not read; unprepared terrain fails the lookup and reads
    nothing; the tile budget is met in order of cell with exact counts at 3, 2, 1 and 0 tiles, and the tile an
    airport area reaches is taken first; 63, 64 and 65 tiles at the default budget of 64 with the 65th named and a
    lookup on it counted as a refusal, not as missing; a corrupt tile sorting first takes no slot, so 63, 64 and 65 good tiles beside it load 63, 64 and 64; 64 and 65 needed tiles (the 65th refuses the start by name); a void
    or corrupt tile fails the start if an area reaches it and is refused and counted if none does; a tile under a
    subdirectory and a symlinked tile are refused by name; the coverage check equals the five lookups it replaces over 20,000 queries about
    the cell edges; the tiles the adapted
    areas reach and the directory lacks are named in order; the span limit of a box and a circle's bounding box, at 20 degrees accepted and just over refused, and a non-finite box, circle or airport refused; an area too wide or not finite refuses the start and is named; a tile
    file name is read back to its cell and every other name is refused; a checkpoint shares the terrain), `coarse.rs`
    (the extent is the box of the blocks held and a box one cell outside it on each side is not inside; a lookup equals
    the scan of every cell for the three outcomes, too large, not finite and outside the extent; a gap between two
    grids is missing) and `chart_raster.rs` (a block no sector paints is not held and every lookup equals the lookup of
    the block built on demand, over a grid of points from 36 to 44.5 N including the 43 N edge; a checkpoint shares the blocks; a chart with no sector holds none).
- **OA-REG-101** A terrain tile the session did not load is never silent. `load_regional_data` returns, in the
  session's provenance, every tile refused at setup with its file name and reason (`terrain_tiles_refused`: past the
  tile or resident-byte budget, void, or unreadable) and the tiles the adapted airport and clearance areas reach that
  the terrain directory lacks (`terrain_tiles_missing`). A tile no area reaches does not fail the start (the laptop
  run on the Chicago adaptation refuses 35 of 99). While any tile is refused, the terrain warning carries a standing
  `TERRAIN NOT LOADED` notice with the number of tiles, for the whole session and through a checkpoint, on the status
  strip as a degradation of the net (OA-SAF-024: it is one of the reasons the also line lists, in code order as the
  sixteenth, and a line too full to write it counts it in its ` +N MORE` tail). Tiles missing from the directory are
  reported in the provenance and counted in the floor statistics, and do not raise the notice.
  - **Tests.** `msaw_bridge.rs` (none refused, the net runs; one unreadable tile refused and named, the notice with
    count 1 on every cycle and in a checkpoint copy; three refused, the count 3 shown beside refused obstacle lines),
    `oa-display` `tests/safety.rs` (the line `MSAW ALSO: TERRAIN NOT LOADED 35`; a count of zero is no line; on a line full
    of two other reasons the notice is left out and the tail says one) and `oa-safety` `tests/safety.rs` (the code 16
    and its 18-character text).
- **OA-REG-102** Every failure or refusal text the scope, the console or the technician can show names what to do
  next, or says why nothing is to be done. `docs/operations/messages.toml` has one row for each text of the
  display's entry and refusal tables, console and tool errors and banners (`crates/oa-display/src/core`) and of the
  regional session's operator, hold, sector, sign-in, special-use, view, alert-control, CRDA and MCI texts
  (`tools/oa-regional-session/src`), with its id, text, the condition that shows it, the next action and the source.
  A text either says its next action (`in_text`), was changed to say it (`changed`), needs none (`no_action`, the
  refusal is the answer) or is held with why (`held`). Where the right action is a facility procedure we do not know,
  the text ends `REPORT TO TECHNICIAN` and the row says why. A refusal reason of the display is `REFUSED: <reason> -
  <next action>`, and its longest is drawn on the 1200 by 604 scope, the smallest the console takes.
  - **Banner lines.** The banner lines of the safety display (feeds, nets and their reasons, frozen picture, record,
    probe, display error), the surveillance state words of the status area, the surveillance-lost mode label and the
    target notices say ` - REPORT TO TECHNICIAN`. The extra 23 characters make the widest line, `CONFLICT ALERT
    DEGRADED: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64`, 119
    characters, so the reserved header width is 6 + 119 * 10 + 4 = 1200 px (it was 962 px with the 8 px row, and 778 px before the added words), which two tests pin
    (`the_reserved_header_is_as_wide_as_the_widest_banner_line`,
    `profile_width_covers_reachable_safety_text_and_rejects_unrenderable_family_budgets`). The real R-position screens
    are 3840 px wide, so the minimum profile width is not a limit there.
  - **Lost surveillance.** The `SURVEILLANCE LOST` word keeps its 24 px size, text and colour. Directly under it, centred
    on the same column in the same alert colour, `REPORT TO TECHNICIAN` is drawn at the banner's 12 px, 7 px under the
    word's box. The two lines are one unit: where they would cover a row of an alert list, the coast list or the status
    area, the unit moves down together (OA-DSP-124). No message is held now.
  - **Check.** `tools/gen_messages.py --check` reads the listed source files outside their test modules and fails
    when a message literal has no row, when a row's text is no longer in its source, when a failure has no way of
    naming its action, when a technician row lacks `REPORT TO TECHNICIAN` in its text or its why, or when
    `docs/operations/MESSAGES.md`, generated from the table, is stale. A literal that is not a message (a name, a
    word of a longer line) is a `[[label]]` with why.
  - **Tests.** `tools/test_gen_messages.py` (a complete table passes; a new literal with no row, a stale row, a
    failure with no way, a technician row without its text or why, a held row without why, a repeated id or text,
    a text over 110 characters, and a label without why each fail; the real table and page are current),
    `core::interaction::tests::every_refusal_names_what_to_do_next_and_is_drawn_on_the_smallest_scope`, run in the
    `check` job beside the capacity table test.

- **OA-REG-108** A track entry is written to the input log as a record (tag 42) and the digest of the
  auto-acquisition area file as a setup record (tag 43), and the session replays both. A replay without the file, or
  under another one, is refused at its first record. A log written before the records existed replays as it did
  (`old_log_replay.rs`).
  - **Tests.** `track_control_tests.rs` (`a_track_command_is_written_to_the_input_log_and_read_back_whole`);
    `operator_track_control.rs` (`an_area_file_gates_acquisition_and_is_part_of_the_replay`).

- **OA-REG-109** When the engine is restarted from its input log, the display is told the time the picture was
  absent. The restart resumes by recovering the old log to its last whole record, in the last of its files, applying every record up to there to a new session
  and writing it to a new log (`resume`), so the restarted engine reaches the state digest of an uninterrupted run at
  the last logged cutoff. The shell then writes a `HostNotice` record (tag 44, class 1, the milliseconds absent on the
  host wall clock, measured from the stamp of the last logged cutoff) before the first new cutoff; the frame carries a
  required status of kind 24, subject 0, `ENGINE RESTARTED - PICTURE ABSENT {s.t} S - REPORT TO TECHNICIAN` (message
  700), for 60 seconds of engine time (`NOTICE_SHOWN_NS`). A replay of the new log gives the same status at the same
  frame. The tracks, flags and open alerts are those of the uninterrupted run at every cutoff. When the old log had
  stopped (OA-REG-078, A stopped log) the restart is told so (`Resumed::stopped`): what is rebuilt ends at the stop, and the
  picture went on after it for a time nothing holds. The notice is then of class 4 and the time from the log's last cutoff
  is given as the most it can have been absent, `PICTURE ABSENT UP TO {s.t} S`, or as `UNKNOWN S` when the wall clock was
  stepped back as well. A build from before class 4 refuses the record by name. When the new log stops while the session is rebuilt it is told that too
  (`Resumed::new_log_stop`).
  - **The old log.** A restart takes the old log's lock and holds it while it runs, so it is refused while an engine has that log, one that
    only hangs included, and no two restarts of one log run at once (OA-REG-138). A log with no lock file is not restarted from.
  - **From a state.** A restart begins at the newest usable state of the old log (OA-REG-156), as a standby does (`resume_from_state`): a
    state refused is said, the one before it is tried, then the first record. A state with less than 20 s of cutoffs behind it is passed
    over, so that the answers carried to the displays are those of a restart from the first record. A state inside a file is
    tried before the one the file begins with, and is passed over when it is cut off or damaged, when it is of a place the
    file does not hold (a log that lost its last records), or when the evidence of the records before it is not whole. The new
    log's file then begins with the records and the evidence lines the old one had before the state, copied as they are
    and not computed again, so only a replay verifies them. Only what is from the state on is applied; only the files from
    the state's own on are read; the counts of records and of cut bytes are those of the session, and the line in `.recovery` says from which
    file the reading began. The files before are not read, so a restart does not verify them: only a replay does.
  - **Weather files.** A restart and a standby put the file of each weather record they read into the store of the log they write, so the
    store beside a log has the files of its own records, those rebuilt included, up to half a store's bound. A replay, a restart and a
    standby look there and then beside each log that wrote the files before (`<log>.before`). One in none is said and not drawn
    (OA-WX-021), and a listed log that is not there is named with it.
  - **A restart that ends.** It can be made again from the same old log wherever it ended, until it has taken the successor name, which
    it does last, when its own log holds the whole rebuild on its disk. From then on the old log is refused with the name of the new
    one, which is restarted from. `.recovery` of an earlier try is kept: the next is `.recovery.1`, and so on. Each try needs a new
    place for its log.
  - **What does not stand.** What the old run said of itself and of its host (the log behind, a late frame, the host on
    battery) is cleared by a record at the end of the rebuild when it stood at the end of the log, since the new engine's
    own watches begin with nothing raised. They raise it again when it is so of the new engine.
  - **The old records.** The new log begins with the records of the old one, byte for byte: how far the rebuild itself is
    behind its disk is not recorded.
  - **The frame number.** The `sequence` of the first frame after a restart is higher than that of any frame a display was
    shown before it. It is the count of the run's frames, which a rebuild takes from the log, plus a step for each restart:
    2^20 and the milliseconds from the last logged cutoff to the end of the rebuild on the host wall clock (`number_step`).
    `resume` writes the step as a `HostNotice` of class 5, on disk before that frame is made, so a replay gives the same
    numbers. The milliseconds are past the frames the log did not keep, and past those of another engine that took over
    from the same log in between; the 2^20, the frames of twelve days, holds when the wall clock was stepped back. The step is
    in no state digest. A log from before class 5 holds none and replays as it did; a build from before it refuses the
    record by name.
  - **Its width.** The number is 64 bits on the wire. Frames at one a second use it up in 5 x 10^11 years, and restarts at one a
    second, each 2^20 and the time since the last, in 5 x 10^5 years. Past 2^64 - 1 it goes on from 0, and a display takes the
    lower number for a new frame.
  - **The program.** `regional-scale-load --serve LOG --feed-from UNIX_S --resume OLD` goes on in LOG with the session of the log OLD, with
    the displays and the console as `--serve` has them (`served_again::serve_again`). LOG is in another folder than OLD. A session that
    was closed is not gone on with. It says `resumed`, with the records and cutoffs, the file it began from, the wall clock and the
    milliseconds the states, the recovery and the log took. `--supervise DIR` does the same by itself when DIR holds a session that was
    not closed: from the newest log of the succession, followed by the successor names, so never from a log that has one. An engine of
    that session that is still there refuses it. The feed is given as before: its cutoffs that fell due while nothing ran are not given again.
    Tests: `tools/oa-regional-measure/tests/serving_cli.rs`.
  - **Limit: the time it takes.** The log behind the state is stepped again, up to a file's 300 s of cutoffs, so the time does not grow
    with the age of the session, and is long. Measured on the recorded hour with displays on a GitHub runner, killed at 303, 1,190 and
    3,290 s: 49 to 50 s from the start of the process to the first frame, the states 0.2 s of it and the recovery 0.3 s, the rest the 290
    to 300 cutoffs behind the state (at 303 s, from the first record). No limit is claimed. Measurement:
    `serving_drill.rs` (`the_time_a_restart_takes`).
  - **Limit.** Two engines that go on from one log at the same time can give one number to two frames. An engine started
    without the log of the one before numbers its frames from 1.
  - **Limit: conflict alerts after a gap.** When the reports of the time between the engines are missing, a pair can be in alert
    that would not be in an uninterrupted run, until both its aircraft have reported again and for the 3 s an alert then stays
    (OA-CA-076). Measured on 160 synthetic aircraft within 100 NM that each report every 1 to 5 s: 4, 20 and 44 such alerts after gaps of
    2, 10 and 30 s, all of them conflict alerts, none longer than 5 s; none that was due was missing. In 67 of the 68 the vertical rate of
    a climbing or descending aircraft had become unknown without a report (OA-CA-064, OA-CA-065, OA-CA-077); in one its place had become uncertain
    (OA-CA-005). They are shown and not held back, since each may be real. An engine that hears the feed itself through the switch has no gap.
  - **Tests.** `tests/switch_drill.rs` (`a_hundred_switches_keep_the_picture_the_alerts_and_the_handoffs_when_the_feed_is_given_again`),
    `host_faults_tests.rs` (`a_frame_after_a_restart_is_numbered_past_every_frame_shown_before_it`),
    `input_log_recover_tests.rs` (`the_first_frame_after_a_restart_is_new_to_a_display_when_the_log_lost_the_last_one_shown`),
    `input_log_recover_tests.rs` (`what_the_old_engine_said_of_itself_does_not_stand_after_a_resume`),
    `standby_restart_tests.rs`, `input_log_resume_tests.rs`, `entry_chain_torn_tests.rs`
    (`a_row_that_waits_when_the_state_is_taken_is_settled_as_from_the_first_record`),
    `entry_slow_disk_tests.rs` (`a_session_rebuilt_on_a_slow_disk_has_its_whole_log_on_disk_before_it_goes_on`),
    `tools/oa-display-kit-reference/tests/os_faults.rs` (`a_frame_number_that_steps_by_a_million_changes_nothing_a_display_shows`),
    `tests/os_faults.rs` (`kill_9_of_the_engine_and_a_restart_from_its_log_reach_the_state_digest_of_an_uninterrupted_run`,
    `host_faults_tests.rs`, the kit scenario `os_faults`.

- **OA-REG-110** The engine runs on sensor time. No alert, coast, age or expiry reads the host wall clock, so a step of
  that clock changes none of them (the state digest of a run whose clock is stepped at the stamp seam equals the
  uninterrupted run's). The shell compares the wall clock with the monotonic clock over each cutoff; a disagreement
  over 1,000 ms (`CLOCK_STEP_LIMIT_MS`: a slew of 500 ppm is 30 ms in 60 s) is written as a
  `HostNotice` (class 2) and published as kind 24, subject 1, `HOST CLOCK STEPPED FORWARD|BACK {s.t} S - LOG TIMES NOT
  RELIABLE - REPORT TO TECHNICIAN` (message 701), for 60 seconds. The step is rounded to 100 ms. Setting the system
  clock needs root: the drill steps the stamp the engine reads (`seam_injected`).
  - **Tests.** `tests/os_faults.rs` (`a_seam_injected_wall_clock_step_changes_no_state_and_is_published_and_logged`),
    `host_faults_tests.rs`.

- **OA-REG-111** A frame later than its deadline is published. The deadline is the next cutoff, one second after the
  frame's own (`FRAME_DEADLINE_NS`, the definition of `whole_nas_pace`). Late by a whole 100 ms or more
  (`LATE_STEP_MS`) the shell writes a `HostNotice` (class 3, the lateness in ms, at most one day) and the next frame
  carries kind 24, subject 2, `PICTURE LATE {ms} MS - REPORT TO TECHNICIAN` (message 702). It stands until three
  frames in a row are on time (`LATE_CLEAR_FRAMES`), when a record with value 0 clears it. Thread starvation is made
  by a stall between the cutoff and the frame (`seam_injected`); the measure under CPU load is in
  `docs/design/OS_FAULTS.md`.
  - **Tests.** `tests/os_faults.rs` (`a_seam_injected_stall_makes_the_frame_late_and_the_display_is_told_until_it_catches_up`),
    `host_faults_tests.rs`.

- **OA-REG-112** A session that cannot reserve its tables is refused at start, with the reason, not aborted by the
  allocator. `require_room` probes the address space the profile needs (`START_BYTES_PER_TRACK`, 27,648: the
  measured 26,150 bytes a track of the rendered profile with 5.7 percent margin, covering the tables, the conflict
  probe and the first frame's presentation and log writer) against the `RLIMIT_AS` of the process, and the start fails
  with `START REFUSED: CANNOT RESERVE {n} BYTES FOR {t} TRACKS, ONLY {g} WERE GIVEN ({limit}) - REPORT TO TECHNICIAN`
  (message 703) before any traffic. After the first frame the address space does not grow with the frames: nothing
  allocates per frame once the first has been made.
  - **Tests.** `tests/os_faults.rs` (`a_start_that_cannot_reserve_its_tables_is_refused_with_its_reason_not_aborted`,
    the growth test), `memory_guard.rs` unit tests.

- **OA-REG-113** An input log or evidence file that cannot be written or that has been removed under the engine is
  never dropped silently. A write that fails (a file size limit, a full file system, a read-only directory) stops the
  log and the session goes on (OA-REG-078): the strip says `INPUT LOG STOPPED` with the count of records not logged,
  and the picture is the one the uninterrupted run would draw. A file whose last name was removed (`nlink` 0) takes
  every write without failing, to a file nobody can open again; every write and sync refuses it
  (`require_linked`), so the same stop is raised.
  - **Tests.** `tests/os_faults.rs` (`a_file_size_limit_stops_the_log_and_not_the_picture_and_the_display_is_told`,
    `removing_the_log_directory_under_the_run_stops_the_log_and_says_so`, `a_directory_made_read_only_under_a_rolling_log_...`,
    `a_seam_injected_full_file_system_...`).

- **OA-REG-114** Any panic ends the whole process at once. The session installs a panic hook at start
  (`install_panic_abort`) that writes the thread and the reason to stderr and, once a log exists, to `<log>.panic`
  (a new file, synced), and aborts, before any unwinding, so a thread cannot die behind a live process and no catch of a
  panic keeps the session running with a picture nothing updates. The restart reads the reason back (`Resumed::panic`)
  and resumes from the log as after kill -9 (OA-REG-109). Release builds check overflow (RULESET E3), so an overflow
  in the frame loop is such a panic.
  - **Tests.** `tests/os_faults.rs` (`a_seam_injected_panic_in_the_frame_loop_...`,
    `a_seam_injected_panic_in_another_thread_or_the_sync_worker_...`,
    `without_the_hook_a_thread_panic_leaves_the_process_running_on_a_dead_thread`).

- **OA-REG-115** The picture comes first, then the log. In a session with a person at it a disk too slow for the
  input log never makes a frame late: an old picture looks current, and a log that ends says so. A step of such a
  session waits for the log's writer for at most 50 ms in each second of the clock, all its waits together
  (`STEP_WAIT`; so at most 100 ms in any one second), and what does not fit goes on being behind. The log may be
  behind by ten seconds and the one being synced, eleven, and by 1,024 items on the writer's queue (`QUEUE_ITEMS`);
  the records of eleven seconds are 5.3 MB of memory at 10,000 aircraft and 0.5 MB at 1,000. The queue is bounded in bytes
  too, 32 MiB (`QUEUE_BYTES`), some six times those 5.3 MB; one item larger than that is taken when no other bytes wait.
  Past any of the three the log stops, and every second that is on disk is kept. The rows of the entry audit chain that wait are at most 256
  (`MAX_OUTBOX`); past that the log does not stop, and an entry is refused or a row counted as lost (OA-REG-116). The strip says `INPUT LOG STOPPED n, ON DISK TO HH:MM:SS; REPORT TO
  TECHNICIAN` in the alert colour, n the inputs not logged and the time that of the last second on disk (with none on
  disk it gives the count alone), and the frames, the alerts and the commands that take effect at once (OA-REG-116) go
  on. An entry that waits for its record then is under the rule of any stopped log (OA-REG-116, Writers): its row goes to
  the thread that writes only rows, it takes effect once its record is on the chain there, and it is refused at its
  five seconds if that does not come. A second here is a step: a run driven through a recording by hand is behind
  by the steps it has made, however fast they were made.
  Each program has a side, and it is not a setting. The picture is first in the device session of
  `oa-regional-console`, live and training. The log is first, and the step waits for the disk so that the log is whole,
  where nobody is at the picture: a script session of `oa-regional-console`, a recording run by
  `oa-regional-session`, the loads of `regional-scale-load`, and a session being rebuilt from an old log
  (`input_log_recover::resume`), which is driven as its caller set it once all it rebuilt is on disk. A replay
  (`replay-log`) reads a log and writes none. A device session whose log gets no writer thread would sync beside
  its step, so it does not start, and says REPORT TO TECHNICIAN.
  No wait on the input log's writer is without an end. A call on the disk that does not return,
  with no error, is given up at the limit `WRITER_WAIT` (ten seconds, `CHANNEL_CUTOFFS` cutoffs at one a second):
  every wait on the writer (for room behind the lag limit, the hand-over to a full queue, a cutoff's own sync,
  an audit sync, and the close) ends at the first of the input's one deadline, shared by all the waits that input
  makes, and the call the writer is on having run for the limit. A job of audit rows makes several calls and each
  is timed from its own start, here and in the limit of the thread that writes only rows (OA-REG-116). At the limit
  the log stops through the path
  of any failed sync (`INPUT LOG STOPPED`, OA-REG-113): the session goes on, the log stays a prefix, the records the
  writer had not written are counted as not logged, and nothing waits on that writer again. A call that returns
  after the stop moves no count and no item behind it is run; a write that was already in the call lands, so the log
  file can be longer than the stop says by that record. The close does not join a writer for longer than the limit.
  What a close that runs out of it loses is the end of the session as the disk had not taken it: the seconds still
  waiting, their records, and the evidence lines behind them. The log says so: the stop line gives the records
  written, the count of them known to be on disk and the seconds that are not, and the line after it the inputs
  with no record; the close names the log as incomplete, in the manifest too, and writes no completion marker. A log
  that stopped before the close began is stated as OA-REG-078 says (A stopped log).
  A disk that is slow and answers within the limit does not stop the log while fewer than eleven
  seconds of the session wait for it; at eleven a paced log stops, whatever the disk answers, and an unpaced one
  holds its step for room, and stops when one wait reaches the limit. A slow spell that ends inside the bound is caught
  up with nothing lost: thirty seconds at 1 s a sync are. Thirty seconds at 1 s for every call are not, because a second
  is two calls at the least: the log stops at second 16. A bound of 22 s would carry them, with twice the memory
  and up to 23 seconds of the log lost in a crash. A burst of audit rows does not
  bring the log there: rows are put on their chain 64 to a write and a sync, and one flush of them waits at a time,
  each taking the rows written since the last, up to 64, so a full outbox (256 rows) costs four syncs of the chain
  and four of the log however slow the disk is. An entry takes effect only when the flush that holds its own row is
  on disk.
  The slowest disk the log keeps up with is a limit and not a fault. With a step a second, and every ten seconds 16
  audit rows with a controller's command entered behind them, the log keeps up and every command takes effect while a
  sync takes 0.62 s or less (writes that go to the machine's memory at once), or while every call, the writes too,
  takes 0.26 s or less. Just past that the log still keeps up and commands that wait for their record are refused at
  their five seconds (OA-REG-116), some at 0.28 s a call and all from 0.64 s a sync. From 0.72 s a sync, or 0.30 s a
  call, the log falls behind for good: it is ten seconds behind after 317 s and 137 s, and after 33 s and 16 s at 1 s,
  14 s and 13 s at 3 s. The controller then sees `INPUT LOG BEHIND n S` rise to 10 or 11, and each command that waits
  for its record refused with "the entry was not recorded in time; REPORT TO TECHNICIAN". At eleven the log stops,
  the strip says so and the picture goes on.
  Measured in real time over 60 steps with that load (GitHub run 51291751343), the lateness that of the latest
  frame, from when its step was due. A step waits for the disk only where the log is at its bound; the rest, some
  60 ms, is the step's own work on that machine with other tests beside it:

  | Disk | Latest frame | Log | Commands refused |
  |---|---|---|---|
  | 0.1 s a sync | 61 ms late | whole | 0 of 6 |
  | 0.3 s a sync | 62 ms | whole | 0 of 6 |
  | 1 s a sync | 80 ms | stops at second 33 | 3 of 6 |
  | 3 s a sync | 99 ms | stops at second 13 | 6 of 6 |
  | 0.1 s every call | 68 ms | whole | 0 of 6 |
  | 0.3 s every call | 66 ms | whole, 4 s behind at the end | 6 of 6 |
  | 1 s every call | 76 ms (98 s before this rule) | stops at second 16 | 2 of 6 |
  | 3 s every call | 66 ms | stops at second 13 | 6 of 6 |

  The entry audit's own append on the step thread is not bounded by this requirement.
  - **Tests.** `input_log_file_wait_tests.rs` (`a_hung_log_write_...`, `a_hung_log_sync_...`,
    `a_hung_audit_sync_ends_every_kind_of_wait_at_the_limit_and_stops_the_log`,
    `slow_calls_in_a_row_that_together_pass_the_limit_end_at_the_limit_not_at_their_sum`,
    `a_hang_at_close_is_given_up_at_the_limit_and_the_close_says_so`,
    `a_call_that_returns_after_the_stop_changes_nothing`, `a_write_that_returns_late_lands_alone_and_moves_no_count`,
    `an_unpaced_full_queue_behind_a_hung_write_ends_at_the_limit`,
    `a_full_queue_behind_a_hung_write_stops_the_log_and_no_line_waits_past_its_share`,
    `an_operator_step_of_a_paced_run_waits_for_its_share_and_the_log_goes_on_behind_to_its_bound`,
    `a_two_second_stall_is_waited_for_and_does_not_stop_the_log`,
    `without_a_stall_the_bytes_are_the_same_whatever_the_limit`,
    `the_bytes_the_queue_holds_are_four_times_what_eleven_seconds_of_10000_aircraft_take`,
    `a_log_whose_queue_is_full_of_bytes_stops_and_says_so`), `durable_sync_tests.rs`
    (`a_wait_behind_a_hung_call_ends_at_the_limit_and_nothing_waits_after`,
    `every_wait_of_a_paced_run_in_one_second_together_is_no_longer_than_its_share`,
    `the_wait_of_an_unpaced_step_ends_when_the_disk_answers`,
    `the_last_second_on_disk_is_the_one_the_session_named`,
    `the_close_does_not_join_a_hung_writer_for_ever`,
    `a_queue_full_of_bytes_is_met_as_a_queue_full_of_items_is`,
    `an_item_larger_than_the_bound_is_taken_alone_and_an_unpaced_run_waits_for_the_bytes`,
    `a_writer_is_hung_until_its_call_returns_and_not_after`,
    `flushes_do_not_count_toward_the_ten_seconds_and_do_not_put_them_off`,
    `flushes_that_fill_the_queue_give_the_writer_up_and_no_wait_is_without_an_end`), `entry_live_tests.rs`
    (`a_disk_that_is_down_in_a_burst_of_rows_stops_the_log_at_ten_seconds_behind`,
    `one_flush_waits_at_a_time_and_the_next_takes_the_rows_written_meanwhile`), `entry_slow_disk_tests.rs`
    (`a_burst_of_rows_on_a_slow_disk_does_not_stop_the_log`,
    `a_burst_of_rows_on_a_slow_disk_does_not_hold_a_loop_that_waits_for_room`,
    `a_long_job_of_rows_on_a_slow_disk_is_not_taken_for_a_call_that_hangs`,
    `a_long_job_on_the_fresh_writer_is_not_taken_for_a_call_that_hangs`,
    `a_call_that_hangs_later_in_a_job_of_rows_is_given_up_at_the_limit_of_a_call`,
    `a_call_that_hangs_later_in_a_job_of_the_fresh_writer_is_given_up_at_the_limit_of_a_call`,
    `a_close_that_runs_out_of_time_says_what_is_not_on_disk`,
    `a_close_behind_a_slow_disk_that_has_time_loses_nothing`,
    `the_slowest_disk_the_log_keeps_up_with`,
    `a_slow_spell_of_thirty_seconds_is_caught_up_with_nothing_lost`,
    `a_log_past_its_bound_stops_and_the_strip_names_the_last_second_on_disk_and_the_picture_goes_on`,
    `an_entry_that_waits_when_the_log_passes_its_bound_takes_effect_once_its_record_is_on_the_chain`,
    `a_run_with_nobody_at_it_waits_for_the_disk_and_its_log_is_whole`,
    `a_session_rebuilt_on_a_slow_disk_has_its_whole_log_on_disk_before_it_goes_on`,
    `a_restart_is_told_that_its_new_log_stopped_in_the_rebuild`), and for each program's side
    `a_session_with_a_person_at_it_puts_the_picture_first_and_a_script_waits_for_the_disk`
    (`operator_loop_tests.rs`), `the_log_of_a_run_over_a_recording_waits_for_the_disk` (`cli.rs`) and
    `the_log_of_a_load_waits_for_the_disk` (`whole_nas_commands_tests.rs`). Design: `docs/design/OS_FAULTS.md` section 6.

- **OA-REG-116** A controller's entry is recorded on the audit chain after the step that meets it, and takes effect
  only when its record is durable. The step makes no call on the chain, the log or the evidence, so a call that does
  not return delays no frame. What restores or adds a warning, or takes authority away, is never held back by the
  disk. It is on in every session that has a controller in front of it (the device session): that session logs
  `DeferEntries` itself, after its entry chain is set and before its first cutoff, and it is not a setting. Scripts,
  replays, the runs of `main.rs` and a log written before this requirement do not defer their entries and behave
  and replay as they did. A second `DeferEntries`, or one that comes with entries held or waiting, is refused by
  name ("the entries are already deferred; the second deferral is refused and changes nothing") and changes
  nothing, in a live session and in the replay of its log alike. The console has no resume of its own (a restarted
  console starts a new session); the library's `resume` applies the old log's records to a new session, so a log
  that carries the deferral resumes deferred and a script's resumes inline.
  - **Admission.** The entry is admitted at its step and waits (`RECORDING`). Its chain record is queued in a fixed
    outbox (`MAX_PENDING_ENTRIES` entries, 64) and written by a writer thread, never by the step. The chain's
    checkpoint moves only through the logged `ChainFlush` input, and the entry takes effect through the logged
    `EntryApply` input once the flush that holds its record is synced, so the replay of the log appends the same rows
    at the same positions and reaches the same chain.
  - **In force late.** An entry takes effect with the time of the newest report the flight data has, so one whose
    record took longer than a cutoff is in force like any other. It is checked again against the flight as it then
    is: when what it changes no longer has the value it was entered against, or its position no longer has the
    authority, it is refused with that reason. What it came to is always its answer (`tests/entry_commit.rs`:
    `an_entry_recorded_after_later_reports_takes_effect`,
    `an_entry_whose_flight_changed_while_it_was_recorded_is_refused_and_says_so`).
  - **What is on disk first.** The writer writes the record of an input before the rows that follow from it, but only
    the chain is synced with its rows; the log is synced at the next cutoff. In a process that dies the two are there
    in that order. After a power loss a row can be on the chain while the record of its input is not in the log. The
    row then means what it always means, that the entry was requested.
  - **A standby on another machine** (OA-REG-157) is waited for too: an entry then takes effect when its flush is on that disk as well.
  - **Refusal.** An entry whose record is not on the chain within `ENTRY_RECORD_LIMIT` (five seconds from admission)
    is refused (`EntryRefuse`) and changes nothing. A record that lands after its entry was refused means "requested"
    and the refusal is written behind it. A second entry on a flight with an unresolved one, and an entry that finds
    the outbox full, are refused at once. A refusal because the disk did not answer says REPORT TO TECHNICIAN; one the
    controller can act on keeps its own text.
  - **Loss.** An engine record the outbox cannot hold is counted as lost and marked as a gap in the chain; the lost
    mask is in the log and the replay writes the same marker.
  - **Writers.** Every batch of rows, 64 at the most, is one critical section on its chain: the writer takes the
    chain's path first, and only
    then checks that its thread is still wanted and which rows have no result, reads the chain's position, adds the
    entries the outbox lost ahead of a row, appends the records with one write and one sync, publishes the results,
    and frees the path last. The bytes are those of as many single appends. A batch that fails is rolled back and
    tried once more, and its rows are lost if it fails again. The input log's thread and the fresh thread that takes the rows when the log's writer cannot (the log
    stopped, or a call on it has run for its limit) go through that one function, so a row of the live session is
    either published or still inside the call that holds the path. A result of "not written" always means the record
    is not on the chain (the append was rolled back, or the chain is stopped by a rollback that failed), and no
    writer ever asks the chain's file what became of a row.
  - **A call that does not return** keeps the path. Every other writer waits half a second for it and leaves its row
    without a result, to be tried again. A record whose sync has not returned is not accepted, and an entry is
    refused at its time and, once the call has run for the call limit, at once. When the call returns the record is on
    the chain once, as requested, with the refusal behind it. At most two threads that have not returned are left
    behind, the log writer's among them; past that an entry is refused at once.
  - **Restart.** After a restart an entry left unresolved is refused after the chain's tail is read, and one whose
    record landed is reported as recorded, not applied. Every record the writer left behind the last logged flush is
    found, not the first only, so one of a command that took effect at once is not told as lost: the chain is read on from the position the session knows, each record is verified to
    follow the one before it and compared with the rows in order, and a row is passed over only behind the marker a
    writer puts after a loss. The rows that are not there are lost and counted, the next record is preceded by their
    marker, and the session goes on with the chain at the length it was found to have, so the logs of the two runs, one
    after the other, replay to the same chain (`a_restart_finds_every_record_that_landed_and_its_chain_goes_on`,
    `what_a_writer_left_on_the_chain_is_found_by_its_place_and_only_behind_a_marker_past_a_loss`,
    `what_did_not_land_is_counted_with_what_the_outbox_lost_and_marked_ahead_of_the_next_record`). While a session is
    rebuilt from an old log its rows are written where that log says and by nothing else. A held command that was never checked is refused before one
    that was, so no record is queued for a command that is only refused.
  - **Another engine.** An engine that takes over writes a chain file of its own, which its rebuild makes the old one as far as
    the last flush the old log holds. `resume` is given the old file and carries over the records behind that which are rows the log waits
    for (`entry_chain_start::carry`), and the restart above finds them. So an entry a controller made is in force, or it is refused aloud, once; and its record is on the chains of
    both engines, or on neither and marked as lost. The old file is not changed.
    `Resumed::chain` and the error stream say when the old file is not there, is another session's or could not be carried: an entry refused as not
    recorded may then be on it. They also count the records on it that the old log knows nothing of, which a session leaves when its log stopped
    before it: those entries are not in force, they are not carried, and no status on the display says so (limit)
    (`the_record_of_a_waiting_entry_is_on_the_chains_of_both_engines_or_on_neither`, `tests/switch_drill.rs`:
    `an_acknowledged_alert_over_a_switch`).
  - **Loops.** The loops that serve a session wait on the writers' wake (a row result published, a cutoff durable,
    the log failed) bounded by the nearest deadline of the entries, never on a sleep, and a wake that is lost or
    early does no harm.
  - **Families.** The records of every family's own commands go the same way (alert control, holds, sectors, special
    use areas, sign-in, live view and track control). A command that hides or changes something is checked at its
    logged input with its record queued, and takes effect at the input after its record is on the chain, if it builds
    the same record again. A second command on the same table is held unchecked behind the first and is checked inside
    the input that applies or refuses the first.
  - **At once.** A command that restores or adds a warning, or takes authority away, never waits and is never refused
    for the disk: the end of a terrain aircraft inhibit, of an emergency acknowledgment or of a pair suppression; a
    controller's removal of a suppression, inhibit or acknowledgment; a special use area made active, and its expiry;
    a mark of an emergency, a plan or a detail given to one, `EMERGENCY_CHECKED`, and the move of a mark that is on no
    track (OA-CA-095); a sign-out; a track start, start at a point, withdrawal of a release, hold for release, void time, or
    auto-acquisition area turned on. A record of it that is lost is counted in the chain's gap marker and told to the
    controller. The end of a marked emergency, a detail of it set back, its move off the aircraft it is on and its pass
    said to be made wait. A track drop, suspend and free wait, as every hold, sector move, live view change, sign-in, relief and
    other track entry does.
  - **What is held behind.** The subject of an alert control is what it can undo: a removal of a pair, group or area
    control is against every one of those three (a group or an area can cover the pair), of a terrain inhibit against
    every terrain inhibit, of an acknowledgment against that aircraft's; the marked emergencies have a table of their
    own, by mark, which no other control reaches. An entry that marks an aircraft again, or moves a mark to one that has
    one, is refused since that is held, and the end or move of the mark that is held, whichever position entered it, is
    refused with it, so the aircraft is not left with none. A move refused for any other reason (no track has the key)
    is against no other position's entry. An entry on a marked emergency that waited while its aircraft was given
    another callsign is refused with both (`THE CALLSIGN OF E1 CHANGED FROM UAL101 TO UAL909 WHILE THE COMMAND WAS
    RECORDING; ENTER IT AGAIN`). A command that takes effect at once refuses every earlier command on its subject that is
    still held, planned or not, inside its own logged input ("A LATER ENTRY TOOK EFFECT FIRST; ENTER IT AGAIN"). One
    that is refused cancels the held commands of the same position on its subject, and no other position's, in its
    own logged input ("A LATER ENTRY CANCELLED IT; ENTER IT AGAIN IF STILL WANTED"). Every accepted record whose
    command did not take effect is followed by a refusal record of that command, which names the aircraft where the
    command is on a marked emergency.
  - **Long records.** A record longer than a row is held whole in a bounded box, so no command a family accepts today
    is refused for its length.
  - **The refusal record.** The refusal record of an entry refused at a limit (OA-REG-082) is written on a thread of
    its own with a queue of 64, never by the step. A refusal lost to it is counted and told on its row, one console
    line says so when the disk refuses a write, and the close says so in the manifest.
  - **No inline append.** Every call of the inline append in the live path is named in a test.
  - **A device session always has an input log.** With no `--input-log` it writes `session.oalog` in its output
    directory and says so on the terminal at its start; `--input-log` names another place, and the manifest lists
    the file as before. A session whose log cannot be created does not start, and says why. A session with no log
    could not record its entries off the step, so none is made.
  - **The loop thread makes no file call while a session runs.** The files of the console's own record are written
    by one archive writer on a thread of its own (`archive_writer.rs`), in the order the loop gives them: the frame
    files, the rows of `frames.log` and the ring's removals, the spill of the operator journal's window, and the
    preferences written at a sign-out (written beside the file and renamed, so a reader gets the last whole file).
    The writer's queue holds 4,096 items and 64 MiB of frames. A script session, which runs as fast as it is
    driven, waits for room (ten seconds at the most, once) and loses no file to its speed. A frame the queue cannot take, or that the disk
    refuses, is not written, and it is never silent and never costs a live picture: it is counted with its first and
    last sequence, told on one console line at the first and at each doubling, marked `file_not_written` in its row
    of `frames.log` when that can be written and in its manifest row while it is in the ring, and stated in the
    manifest (`frame_files_not_written`, `frames_log_rows_lost`, `frame_files_not_removed`, `preferences_not_saved`,
    `operator_journal_log_failed`). The files of a frame are removed only once its row is on disk: the row and the
    removal are one job, and the files stay, and are counted, when the row is lost. The journal's window is not
    overwritten until its spill is on disk; while a spill has not returned the window fills, the entries that no
    longer fit are counted and told, and the engine, the picture and the audit chain go on. A restart finds the
    journal log as far as the disk wrote it. A healthy disk gives the same directory, `frames.log`, journal and
    manifest hashes as the loop's own writes gave (`archive_writer_tests.rs`, taken from the code before the change).
    `loop_files_tests.rs` names every line that reaches a file in the code the loop runs, with the part of the
    session it belongs to (start, close, a writer's thread, or a path the device session does not take); the loop
    has none of its own.
  - **The close is bounded.** The close of a session ends within `CLOSE_LIMIT` (75 s) whatever file does not
    answer. Its waits have the first 50 s: it drains the entries (30 s at the most), the input log (the writer 10 s,
    the evidence and durable-line files 10 s more) and the archive writer (10 s), each at its own limit or at the
    50 s, so they do not add up past it; the calls on the files after them have the next 12.5 s, and a last sixth
    (12.5 s) is kept for the manifest. A close not finished at 62.5 s is given up and gives up what has not answered.
    The files written so far stay. The record is then stated incomplete: the terminal says `CLOSE INCOMPLETE`,
    `manifest.tsv` has a `close_incomplete` line for each thing that did not answer (with no time that was not
    waited), and no `COMPLETE` marker is written. After two seconds the terminal says `CLOSING: STILL WAITING FOR`
    the call the close is at. A close with nothing hung writes the files it always wrote, and a manifest line,
    `input_log`, that names the input log and holds its length and the SHA-256 of its first and last 64 KiB (the
    whole of a log of 128 KiB or less), so that the close reads at most 128 KiB of a log that may be 4 GiB. The
    line names the log; it is not a check of its contents, which the replay and the entry chain are.
  - **A session that ends in an error closes the same way.** Every error exit (the device session's loop, the
    inventory, a script) goes through that close with no identity: the entries, the input log and the archive
    writer are waited for within the same limit and the journal is written inside it, so the frames, the rows of
    `frames.log` and the journal's spill queued when the error came are on disk, and there is no manifest. What
    the close left out (a file that did not answer, archive items not written, a journal not written) is said on the
    terminal as `CLOSE INCOMPLETE: ... DID NOT ANSWER` and is added to the session's own error, which stays first.
  - **After the close.** `oa-audit-verify` and the replay list the commands whose record is on the chain and that
    did not take effect, with the reason (the refusal record that names them, or no outcome), and the replay of a
    session that closed normally is an error if one has no outcome. A session closed normally is one with its
    durable line, and, where a manifest of this log is beside it (its `input_log` line names the log's file and
    holds its length and the hash of its two ends), a `COMPLETE` marker and no `close_incomplete` line; a close that ended incomplete
    after the durable line was written is not a normal close. A manifest that is not this log's is not read.
  - **Tests.** `tests/entry_commit.rs`, `src/entry_pending_tests.rs`, `src/commands_pending_tests.rs`,
    `src/entry_row_tests.rs` (two writers meeting at a row in either order, a sync that failed with a failed cut, a
    loss tally met while the path is busy), `src/entry_live_tests.rs` (admission to accepted, the hang at every file
    call, the sync that has not returned, the open gap and an append that lands late, the thread budget, the close),
    `src/entry_audit.rs` (the busy path), `src/loop_wake.rs`, `src/operator_loop_tests.rs` (the console's loop with
    the deferral on, with the wake muted, the row shown as accepted or refused with no key, and the measurement),
    `src/entry_held.rs` (the second pass and the first pass), `src/runtime/transaction_tests/alert_control_tests.rs`
    (the alert-control family deferred), `emergency_deferred_tests.rs` beside it
    (`every_alert_control_is_at_once_or_waits_as_the_rule_says`,
    `an_acknowledgment_that_waits_is_refused_only_by_a_removal_that_is_about_it`), `src/entry_inline_tests.rs` (every inline append is named),
    `src/loop_files_tests.rs` (every file call the loop can reach is named), `src/archive_writer_tests.rs`,
    `src/operator_archive_tests.rs`, `src/operator_close_tests.rs` and `src/operator_hung_tests.rs` (the console's real
    loop with each file of the record hung, and all together, against a healthy run), `src/entry_outcome_tests.rs`,
    `tests/input_log.rs`. The families' two passes, the at-once and cancelled commands, the changed row and the alert
    with any disk hung are in `src/entry_live_tests.rs`; the refusal record's writer is in `src/operator.rs`'s tests;
    the console's sign-in row with the deferral on is in `src/operator_loop_tests.rs`. Design:
    `docs/design/OS_FAULTS.md` section 6.


- **OA-REG-117** Every piece of work of a frame, and of the shell round it, is an entry of one list, `FrameWork`
  (`frame_work.rs`), and is safety or non-safety there and nowhere else. Safety: refusals and source shares, applying
  events, feed and notice statuses, tracking, the separation verdicts, the conflict alert, MSAW, the area proximity net
  (not provided), the approach path monitor, CRDA, the wake cue, the mode C intruder alert, altitude and route marks,
  emergency codes, aural events, the flight rows, controller views and flight data, the special use area clock, the
  view commands (a controller changes range and centre on battery), the scope build, the weather layer's making and drawing
  (OA-WX-021), the frame assembly, the input log and the frame archive. Non-safety, in the order they are shed: the
  measurement and statistics (rate histograms, tracker counters, the conflict alert onset ledger, the scale and identity
  measurements), the description of the ADS-B check, the description of the inputs set aside, and
  the conflict probe. A piece in neither list is safety. Each piece begins by asking the list (`admit`), which gives
  safety pieces always and a non-safety piece unless it is shed.
  - **Tests.** `src/frame_work_tests.rs` (`every_piece_is_in_the_list_once_and_has_one_class`, `a_piece_that_runs_runs_only_after_the_list_was_asked`).

- **OA-REG-118** While the input log's last `Power` record says the host is on battery, every non-safety piece is
  skipped and no safety piece is: the tracks, flags, alerts, terrain warnings, feeds, flight rows and statuses (kind 25
  apart) of a frame are those of the same input on mains. The first frame after a record that says mains restores
  every piece. Nothing a skipped piece would have changed is read by a safety piece.
  - **Tests.** `tests/power_shed.rs` (`a_power_loss_and_return_change_no_safety_output_and_only_the_non_safety_work_comes_and_goes`),
    `src/frame_work_tests.rs`, `src/runtime.rs` (`on_battery_a_refused_item_is_still_refused_and_queued_and_only_its_description_is_shed`).

- **OA-REG-119** A late frame (the `HostNotice` of class 3 that stands, OA-REG-111) sheds the non-safety work by rank:
  the first frame it stands in sheds rank 0 (statistics), each further frame one rank more (the ADS-B description, the
  inputs-set-aside description, the probe) to all four. Once the notice is cleared (three frames on
  time in a row) one rank is restored at each frame. The state is a function of the records and the count of frames,
  so a replay of the log sheds the same ranks at the same frames. No safety output changes with it.
  - **Tests.** `tests/power_shed.rs` (`late_frames_shed_the_ranks_in_order_and_change_no_safety_output`),
    `src/frame_work_tests.rs` (`late_frames_shed_one_more_rank_each_and_the_ranks_come_back_one_a_frame_once_it_is_cleared`).

- **OA-REG-120** While work is shed the frame carries one status of kind 25 (OA-DIF-049): on battery, `ON BATTERY {n}
  MIN, SHED: {names}` (message 743; `ON BATTERY, UNDER 1 MIN, SHED:` 746 under a minute; `ON BATTERY, RUNTIME UNKNOWN,
  SHED:` 744 when the host gives no figure), and on mains with late frames `SHED: PROBE` (745), written only from the late frame
  that sheds the probe, the one piece a controller can see go: the ranks before it are shed without a status line, and
  stay in the frame's skip set and counts. On battery the names are all the ranks in order (`STATS ADSB QUAR PROBE`).
  A frame that shows nothing shed carries none.
  - **Tests.** `src/frame_work_tests.rs` (`the_status_names_the_ranks_shed_and_the_minutes_left`),
    `tools/oa-display-kit-reference/tests/power_shed.rs`.

- **OA-REG-121** The shell reads the host's power from a directory in the layout of `/sys/class/power_supply` (`--power-status
  DIR`; a device session reads that one without it): a `Mains` or `UPS` entry with `online` says whether mains is there, a
  `Battery` or `UPS` entry gives the runtime from `time_to_empty_now` or `energy_now` over `power_now`, in whole minutes. A
  directory with no such entry means mains and says nothing. A change (mains lost or returned, or the minutes left
  changing) is one `Power` record (tag 49) written before the cutoff whose frame first shows it; a host on mains at the
  start writes none.
  - **Tests.** `src/power_status_tests.rs`, `tests/operator_power.rs`.

- **OA-REG-122** Each frame records the pieces it skipped, as a set (`RegionalFrame::shed`) and a running count of the
  frames each piece was skipped in, kept out of the evidence text. A replay of the input log gives the same set in the
  same frame and the same state digest.
  - **Tests.** `tests/power_shed.rs` (`a_replay_of_the_log_skips_the_same_pieces_in_the_same_frames`).

- **OA-REG-123** Within a frame the non-safety work runs after the safety work, except four pieces that cannot without
  changing an output: the rate histograms (`note_baro_evidence`, fed from state the next statement changes) and the
  onset ledger are taken as the events are applied and the nets run, the description of an input set aside is made
  as the refusal is routed, and the conflict probe runs before the frame assembly, which reads its cycle
  (`presentation_probe.rs`, `probe_alerts`). The description of the ADS-B check is made after the last safety piece. A
  test names the pieces that begin early and fails on any other.
  - **Tests.** `tests/power_shed.rs` (`the_non_safety_work_that_runs_in_a_frame_runs_after_the_safety_work_but_for_the_two_that_cannot`).

- **OA-REG-124** The drill runs one recorded input twice, on mains and with a power loss and return, and shows every
  safety output identical, the non-safety output absent exactly while on battery, and the time of every safety stage
  on battery not above the time on mains by the rule of `tools/check_time_budgets.py` (a stage fails at a median ratio
  of 1.25 with every round at 1.10 or over when it is 5 percent of the step, and 1.40 and 1.20 from 1 percent).
  - **Tests.** `tests/power_shed.rs` (`the_safety_stages_on_battery_take_no_more_time_than_on_mains_by_the_budget_rule`).

- **OA-REG-125** The session's mode (OA-TRN-001) is the first record of the input log, `Training` (tag 50, a setup record
  with no body), and the runtime takes it before its first cutoff, once: a second `Training`, or one after a cutoff, is
  refused and the session stands in the mode it had. A replay sets the mode from the log. A log with no such record is
  live, and every log written before it is. The log reader refuses a log with the record anywhere but first (OA-TRN-001).
  - **Source.** Ours.
  - **Residual risk.** A tool that skips setup records reads a training log as a live one; none of the repository's does.
    A log whose record was removed and its chain made again is a live log to every reader.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`a_session_is_live_until_a_mode_is_chosen_and_the_mode_is_chosen_once`,
    `a_mode_is_not_chosen_once_the_first_cutoff_was_taken`), `src/training_tests.rs`
    (`a_training_record_is_tag_50_with_no_body_and_is_read_back`,
    `the_mode_in_the_log_is_in_the_first_frame_and_a_replay_of_the_log_is_in_it_too`), `tests/operator_training.rs`.

- **OA-REG-126** In a training session every frame carries the status of kind 26 first, before every other status; in a
  live session no frame carries it (`docs/interface/PRESENTATION_FRAME.md` gives its place in the interface, OA-DSP-193 to 196 the
  display's).
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`a_training_session_says_training_first_and_a_live_one_says_nothing`),
    `tests/operator_training.rs`.

- **OA-REG-127** The console's start refuses a combination the mode does not take, with every reason at once, and the
  session does not start: `--training` with `--input` is a live input in training (OA-TRN-005), and `--training` with
  `--replay-log` is not a session (a replay takes its mode from the log). `--training` with `--preferences` is an output to
  a live consumer (OA-TRN-006). A live start refuses a recording the simulator wrote (OA-TRN-008).
  Refusals are counted and told on the terminal.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/operator.rs` (`the_options_of_a_training_session_are_read_and_a_live_input_in_it_is_refused`),
    `tests/operator_training.rs`.

- **OA-REG-128** The words of the pilot are read by the console whether typed at a script or at the device, before the
  grammar that makes a request of the engine, and have no form as a request: a training session tells them to the
  pilot of the selected flight (OA-TRN-012), and a live session refuses them by name and counts them (OA-TRN-016). They
  pass the gate of OA-REG-082 as every entry does, and a line past a word's bounds is taken as that word.
  - **Source.** Ours.
  - **Tests.** `src/operator.rs` (`a_pilot_word_is_an_action_of_the_script_and_has_no_request`),
    `tests/operator_training.rs`.

- **OA-REG-129** A training session's answers (OA-TRN-013, OA-TRN-014) are made by the console between cutoffs, and the
  neighbouring position's acceptance enters the queue as an ordinary command at the cutoff that reaches its time: it is
  recorded in the input log like a controller's, and a replay of the log reproduces it without the simulator.
  - **Source.** Ours.
  - **Tests.** `tests/operator_training.rs` (`the_neighbour_accepts_a_handoff_ten_seconds_after_it_is_offered_and_the_log_replays_it`).

- **OA-REG-130** A training session's settings and manifest say `mode TRAINING` and `traffic SIMULATED`, its journal
  carries a `TRAINING_REFUSALS` row with the counts of OA-TRN-009 when any refusal was made, and its device log is named
  `training.oalog`. A live session's say `RECORDED_REPLAY` as they always did.
  - **Source.** Ours.
  - **Tests.** `tests/operator_training.rs` (`a_training_run_is_recorded_apart_from_a_live_one`).

- **OA-REG-131** A host says a node is configured with the input `Node` (tag 58; `regional_set_node` applies it),
  written to the log once at the start; NODE is then the first rank shed and the pieces' ranks follow it. After the first
  cutoff it is refused, and so is a log that holds it there (`NODE_AFTER_START`). Open: a reader does not take a cutoff
  with performance envelopes (tag 10) for the first, so of a log with no other cutoff before the record it is the
  session that refuses it, not the reader. The record changes no
  frame while nothing is shed, a session with no node writes none, and a log without it replays with no node.
  - **Tests.** `src/frame_work_tests.rs`, `tests/power_node.rs`.

- **OA-REG-132** With a node configured the node's rank is shed on battery and from the first late frame, and the shell
  tells its node from it (`ShedFeed`, which begins from the power of the node's start): `Event::Power` on a change and `Event::LateFrame` for each frame that
  sheds the rank on mains.
  - **Tests.** `src/frame_work_tests.rs`, `tools/oa-node-check/tests/power.rs`.

- **OA-REG-133** The status of kind 25 names NODE first among what is shed when a node is configured; with none it is as
  it was. A late frame that sheds only the node writes no status.
  - **Tests.** `src/frame_work_tests.rs`, `tests/power_node.rs`.

- **OA-REG-134** With a node configured, every safety output of every frame on battery and under late frames is that of
  the run with no node on mains, and a replay of the log gives the same state digests.
  - **Tests.** `tests/power_node.rs`.

- **OA-REG-136** The input log of every session names the rules its run judged traffic under, by a number, before the first
  cutoff (record 57). The numbers and what each means are the table at the head of
  `tools/oa-regional-session/src/session_rules.rs`; a change of rule that can change a replay takes the next one. A
  replay runs the present rules, whatever the log names, and says first, naming both, when the log's are earlier ones that
  can have judged that session otherwise. A log that names a later number than the program knows is refused.
  - **When it is said.** For the conflict-alert rules of number 1 (OA-CA-008, OA-CA-035): when the preset has two vertical minima, or an
    area inhibit of conflict alert was accepted in the log. For the probe's of number 2 (OA-REG-073): when a volume of the
    preset, the default included, has a vertical minimum over 1,000 ft. The probe's list is in no digest of the evidence, only the banner's count of
    pairs not evaluated is, in the picture, so such a replay can match and list other conflicts, and the notice says so.
    For the conflict-alert rules of number 7: when two volumes of the preset have different minima, horizontal or vertical (OA-CA-070), and,
    in a line of its own, when an area inhibit of conflict alert was accepted in the log, since which alerts of coasting tracks it hides
    changed (OA-CA-035). That second rule was in the program before the number, so a log that names 4 to 6 can be of a run that had it
    and gets the line needlessly.
    A session with no preset has one minimum and admits no inhibit (OA-CA-060), so its replay says nothing of any of these. For
    the gap rule of number 3 (OA-REG-035): when two cutoffs in turn of the log are over 60 s apart. For the display reports
    of number 4 (OA-DIF-053): when the log holds a report of more than 672 items. For the `SUA` line of the strip of number 5
    (OA-DSP-202): when a frame of the session held a special use airspace alert. For the lists of number 6 (OA-DSP-203): when
    a frame held an alert marked as the position's. For the holds of number 8 (OA-FLT-087): when the strip told of one. For the flight
    table notice of number 9 (OA-REG-146): when the strip gave it. For the held callsigns and the address-first join of
    number 10 (OA-REG-085, OA-FLT-090): when a report without a callsign left a held one standing, or a proposed plan that
    states an aircraft's address was passed over for its code or stood beside the active plan drawn on it, or a level
  bust waited on a late feed (OA-FLT-091), or a flight had its full block at a center other than
    `ZAU` (OA-DSP-116). For the tracks of number 12
    (OA-TRK-453, OA-TRK-454): when the session took a ground report or the filter dropped a velocity; a ground report of an
    aircraft that had no confirmed track gets the line needlessly. For the positions of number 13 (OA-FLT-094): when the
    session had a sector config, whether or not an entry was made. For the published velocity of number 15 (OA-TRK-493):
    when a coasting track was published with another velocity than its row's; not said for a log that names no rules,
    since the programs that measure and drill write such logs under the present rules. For the speed after a gap of number
    19 (OA-TRK-494): when the session updated a track, needlessly where no gap met the rule; not said for a log that names
    no rules. Each
    change has a line of its own. A log
    that names no rules is of an earlier number than 3.
  - **A resumed session.** Its new log is judged as it is written, under the present rules, and names them.
  - **The session's center.** A plan is a session's own only when its center is the session's. That center is the
    facility its adaptation was compiled for, written as the flight feed writes a center: `ZJX`, and nothing after it. A
    model compiled from no source, which is the synthetic one, has `ZAU1`. A name that is not one to four letters and
    digits starts no live session. A log says which center its session had by its rules number with its adaptation: one
    that names rules 10 or a later number had the adaptation's, and one that names earlier rules, or none, had `ZAU1`, so
    its replay has `ZAU1` too (the recorded hour had its facility's before, and keeps it). The settings file of a session
    names it.
  - **A feed of another center.** While plans are held and none is of the session's center, the strip says `NO FLIGHT
    PLAN OF CENTER ZJX - CHECK THE FLIGHT FEED - REPORT TO TECHNICIAN`. The synthetic model's session does not.
  - **Limits of the center.** One plan of the session's own center, a controller's entry too, ends the notice, so a feed
    that has lost most of its own plans is not told. The flight feed names only en route centers (SFDPS `flight@centre`):
    a session on a terminal facility's adaptation has its own code and no plan of this feed is its own, which the notice
    says. Recording import's `--centre` stamps the surveillance rows with what it is given; the flight rows keep the
    feed's code. The measuring programs for a real adaptation still run under the code with a `1` after it and give it
    to the plans they keep.
  - **Source.** Ours.
  - **Tests.** `a_replay_says_the_conflict_alert_rule_changed_only_when_it_can_have_mattered` (`operator_log_limit_tests.rs`),
    `a_log_of_rules_1_says_the_probe_rule_changed_and_what_the_evidence_leaves_out` (`operator_probe_rule_tests.rs`),
    `a_session_of_a_facility_has_the_plans_of_its_own_center`, `a_replay_of_a_log_of_earlier_rules_keeps_the_center_zau1`,
    `a_feed_of_another_center_alone_is_told_on_the_strip`, `a_state_gives_its_center_to_a_runtime_of_the_same_facility_only`,
    `an_adaptation_that_names_no_facility_code_starts_no_session` (`session_centre_tests.rs`),
    `a_session_resumed_from_a_log_that_names_no_rules_names_them_in_its_own` (the same file),
    `a_replay_says_the_report_rule_changed_only_for_a_long_report_in_a_log_of_earlier_rules` (`operator_crowded_tests.rs`),
    `a_replay_says_the_sua_line_is_new_only_for_a_log_of_earlier_rules_with_such_an_alert` (`operator_probe_rule_tests.rs`),
    `a_replay_says_the_lists_changed_only_for_a_log_of_earlier_rules_with_a_position` (`operator_crowded_tests.rs`),
    `a_replay_says_the_track_rule_changed_only_for_an_earlier_log_with_a_ground_report` (`ground_records_tests.rs`),
    `a_replay_says_the_gap_rule_changed_only_for_a_log_of_earlier_rules_with_a_long_gap` and
    `a_record_of_other_rules_than_a_build_has_had_is_refused` (`session_rules.rs`),
    `a_replay_says_the_strip_changed_only_for_a_log_of_earlier_rules_with_a_full_table`
    (`runtime/flight_refusals_tests.rs`),
    `a_coasting_turn_is_published_as_held_while_the_row_the_alerts_read_turns_on` (`presentation_tests.rs`).

- **OA-REG-135** The rows of a frame are the tracks the tracker holds at the frame's time, one row each: the rows of
  the tick that ends the frame, which is made after every report and plot of the frame is applied.
  - **Why.** The tracker also makes a row when it applies a report or plot, and one timed at the frame itself has the
    frame's time. What is applied after it in the same frame can take its track away: the radar track ends into the
    address track of its aircraft (`ADOPT_RETIRED`), a late report begins the track again, or a backlog steps the clock
    back. The row then had no live track and the session ended with `emitted row has no live track`.
  - **Count.** Such a row is not in the frame, takes no place in a full table, and is counted; the count of the session
    is written at close to the manifest as `rows_of_ended_tracks` when it is not zero. The aircraft whose radar track
    ended has the row of its address track. A tick's row with no live track still ends the session.
  - **Source.** Ours.
  - **Hazard.** HZ-SURV-STATE-001.
  - **Tests.** `tools/oa-regional-session/src/surveillance/tests/row_track_tests.rs`, `frame_index_tests.rs`
    (`only_the_rows_of_the_tick_are_the_frame_and_an_update_without_one_is_counted_apart`), `src/operator.rs`
    (`closing_a_session_names_the_rows_of_ended_tracks_in_the_manifest`).

- **OA-REG-163** Each hazard of the hazard log has in `docs/safety/field-monitoring.toml` one to three counts that show
  it happening or its guard failing in service, or the reason nothing counts it, and each of those counts is written by
  a running program. The console writes its own to the operator journal as `COUNTS`, the session's time in seconds, then
  `name=value`: every count with its first frame, those that changed at each minute of session time after, every count
  again each hour and at the close. dis-compare ends its summary with the counts whose names start with `dis.`.
  - **Count.** From the frame where this engine began to run the session; a count the tracker, the flight table or the
    runtime keeps over the session is theirs. A count of one cycle is added up over the frames; a pair or an aircraft
    left out in ten cycles is ten.
  - **Source.** Ours.
  - **Residual risk.** A session with no frames writes none, and a full journal takes no row. The counts do not move a
    saved state: an engine that takes a session over counts its own from the frame it began at. No reading has a figure
    from a requirement or a measured baseline. `HZ-CUTOVER-001` has no count: no program runs the migration crates.
  - **Hazard.** `HZ-EVIDENCE-001`.
  - **Tests.** `tools/oa-regional-session/src/field_counts_tests.rs`, `src/operator_session_tests.rs`
    (`the_console_writes_the_counts_at_the_start_and_at_the_close`), `tools/oa-dis-compare/src/compare.rs`
    (`the_summary_ends_with_the_counts_in_service`).

## Flight and track state out as FIXM (oa-regional-session)

- **OA-FIXM-029** When `OPENATCA_FIXM_OUT` names a socket path, the console publishes after each frame one document of the
  flights that changed: a FAA NAS 3.0 `MessageCollection` of FIXM 3.0 as `oa-fixm` reads it, one `message` a flight.
  - **A flight element** states the whole flight as the session holds it: GUFI, centre, callsign, departure, arrival,
    plan identifier, status, assigned and interim altitude, beacon code, aircraft type and address, controlling unit,
    handoff, and the position, altitude, speed and velocity of the track joined to it. A field held in doubt is left out,
    and a field left out is not held. A flight that is gone is stated once as `DROPPED`.
  - **Not carried:** a departed flight apart from an active one (both `ACTIVE`), the requested altitude, route text,
    RVSM statement, field ages, coasting, vertical rate, and a track with no flight plan. The source is
    `system="OpenATCA"` with no FDPS source code: nothing is a center's own message.
  - **Who publishes.** A training session refuses the option at its start (OA-TRN-005) and sends nothing. Of a served
    session only the engine that serves publishes: a frame's document goes where the frame is given to the displays,
    after the seat has been asked again, so a standby and an engine that has lost its seat send none. An engine that
    takes over opens the path over the socket file left there, and its first document holds every flight. A served
    session with no displays publishes nothing. A socket that does not open is said on the console's row and tried
    again with each frame.
  - **Source.** Ours.
  - **Tests.** `tools/oa-regional-session/src/runtime/fixm_out_tests.rs`
    (`what_a_client_reads_back_is_the_session_state_on_a_synthetic_hour`, `a_flight_that_is_gone_is_told_as_dropped`);
    `src/operator_served_tests.rs`
    (`a_served_session_publishes_only_where_its_frame_is_given_and_tries_its_socket_again`,
    `a_console_publishes_its_frame_and_a_training_one_is_refused_and_sends_nothing`);
    `tools/oa-regional-measure/tests/serving_seat.rs`
    (`seat_only_the_engine_that_serves_publishes_fixm_and_the_next_begins_with_every_flight`).
- **OA-FIXM-030** The socket is the local stream of the display interface (OA-DIF-023), stream version 2: each document is one
  frame message, after the count of documents that subscriber missed. It begins with `name: value` lines (`content-type`,
  `source`, `timestamp`, `flights`, `full-state`, `frames-not-sent`) and an empty line. The session never waits: a thread
  of its own writes, a frame it has no room for is counted and its changes go with the next, and a subscriber that has
  just connected is sent the full state, at most 1,000 flights a document.
  - **Limits.** The names of the header lines are ours; the message properties of SWIM's flight service are not held
    here. A subscriber that misses documents learns how many, and connects again for the full state. A run over a
    recording publishes nothing.
  - **Source.** Ours.
  - **Tests.** `tools/oa-regional-session/src/runtime/fixm_out_tests.rs`
    (`a_subscriber_on_the_socket_is_given_the_full_state`).

## Meter times of the metering publication

- **OA-REG-159** The metering publication (TBFM) reaches a session as `METER` rows of the normalized input, under the
  flight source. A row names its flight as the publication does, and applies to the one flight of the session that has
  its plan identifier; else to the one with its callsign and both airports (the publication's three letters are the
  feed's four without the K); else to the one with its callsign. A row that names none, or two or more, or names one by
  one name and contradicts it by callsign or an airport, applies to none and is counted. No nearest guess is made. A
  `METER` row is no word of the flight feed: the feed is not read as heard because the publication was.
  - **Source.** Ours; the publication's names are read in `docs/TBFM_SURVEY.md`.
  - **Limits.** A row that comes before the session has heard of its flight applies to none, and since the publication
    sends changes, that time is not held until it is said again. How often this happens is not counted.
  - **Figure.** `meter-figure` counts, on a recording, how many flights crossed their meter fix within 1 minute of the
    last frozen STA. It is TBFM's own plan against what the aircraft did, not an error of this software.
  - **Tests.** `meter_tests.rs`, `session_state_meter_tests.rs`.
- **OA-REG-160** The session holds, for each flight, meter fix and centre: the scheduled time (STA), the estimated time
  (ETA), the freeze word and the route's scheduling fix, each as last said, with the source time it was said. A row
  changes only what it says; one older than what is held changes nothing; an empty time takes the value back; a centre
  takes back its own; times are dropped when the scheduling fix changes, and all of a flight's in the cutoff in which it
  is over, whether or not the cutoff has a `METER` row. A new
  flight and fix past the room (one for each flight the session holds) is counted and overwrites nothing.
  - **Why it differs from the replay.** The public publication gives no scheduled time at the meter fix: the one it gives
    is at the route's scheduling fix, which in most routes has the meter fix's name. OA-RPL-007 does not put it in the
    meter fix's place, and the replay is unchanged. The session holds both times at the scheduling fix, so that one point
    is compared with itself, shows it under its own name and says whether it is the meter fix. A time at the delay fix
    is not taken for it.
  - **Tests.** `meter_tests.rs`, `session_state_meter_tests.rs`.
- **OA-REG-161** A frame tells a display the meter times (overlays of kinds 18 and 19,
  `docs/interface/PRESENTATION_FRAME.md`): for each flight and meter fix with a scheduled time, that time, it less the
  estimate, the freeze word, whether the point is the meter fix, and whether the centre's publication has been silent for
  more than 5 minutes (the times are then stale); in the order of the fix and then the time. At most 2,048 are listed and the rest
  counted. With them it tells the age of the newest `METER` row heard, which a display must show: it is all that tells
  of a publication gone silent.
  - **Source.** The estimate shown is the publication's and is not our route prediction. The difference of the two times
    is the delay to absorb; that it is given as scheduled less estimated, in seconds, is our choice.
  - **Limits.** The reference display does not draw them. A time's age is not a mark of staleness: the publication sends
    changes, and over four recorded hours a standing STA stood more than 30 minutes after it was last said for 31 % of
    its time. On the recorded day no centre's publication was silent for more than 96 s but once, for 485 s.
  - **Tests.** `meter_tests.rs`.
- **OA-REG-162** The rows are in the log with the cutoff's other rows, and the table is a part of the session's state, so
  that a restart and a standby hold what the engine held.
  - **Tests.** `session_state_meter_tests.rs`.
