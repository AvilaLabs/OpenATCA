# Defect detection log

Every defect found in OpenATCA's own code or evidence gets one row here, naming the method that
found it. The log exists to show which verification methods find real defects, so effort goes
where defects are found. It started on 2 December 2026. Rows before that date are the ones whose
method is on record; earlier defects without a recorded method are not reconstructed.

Methods are named from this list.

- **Real-data run.** A recorded hour or excerpt of real traffic through the product.
- **Mutation testing.** A surviving mutant in the CI mutation shards.
- **Kani proof.** A counterexample from a bounded proof.
- **Class check.** The core and shell class rules (`oa-trace --test classcheck`).
- **Trace check.** Requirement, test and hazard links (`oa-trace`, `generate_safety_tables.py`).
- **Pinned digest.** A frame, pixel or output digest that moved.
- **Unit or integration test.** A test that failed when the defect was introduced.
- **Review.** A person or an independent agent reading code, output or a rendered frame against a
  source.

A defect that one method found and another later confirmed is listed under the method that found
it first.

| Found | Defect | Method | Fix |
|---|---|---|---|
| 2026-12-02 | Two close aircraft (0.5 NM with radars about 40 NM away, up to 1.5 NM with radars beyond 220 NM), each seen by only one radar: the second one's plots are applied to the first one's track, so it never gets a track and nothing says so | Unit or integration test (a report test written to find why one aircraft gets two radar-only tracks) | Open; stated as a limit in OA-TRK-323 |
| 2026-12-02 | The altitude check and the ownership mark used an assigned altitude, interim altitude or owner that the source had marked in doubt, against OA-FLT-045 | Review (reading the code to write a test for a surviving mutant; mutation testing did not name it) | On `wip/after-next`, in the next train |
| 2026-12-02 | One radar-only aircraft with two tracks: every plot fits both, so every plot is held and both tracks starve (capacity target 22: 13 plots held in a row) | Scale run (64-radar fusion, synthetic traffic) | Open, variants being measured on `wip/cap-fusion` |
| 2026-12-02 | A sector change could leave a flight with nobody working it and no flag: one accepted early by a position that then closes, and an open handoff toward a sector that moves | Review (of the new library) | b6f6036, in `wip/fourth` |
| 2026-12-02 | Two radars confirming one aircraft in the same second each started a track. Not a defect: E7 and OA-TRK-323 keep both and flag them. The capacity test had assumed one track per aircraft | Unit or integration test (the 300-target, 64-radar fusion test) | Test being changed on `wip/cap-fusion` |
| 2026-12-02 | A full ADS-B queue refused the same 208 aircraft's reports every second | Unit or integration test (the 10,500-target capacity test) | Queue size raised on `wip/cap-fusion`; the spread of losses is open |
| 2026-12-02 | A failed or full input log stopped the live session | Review (while writing the requirement text) | In progress on `wip/input-log` |
| 2026-12-02 | The input log could be written up to 4 GiB but replayed only up to 1 GiB | Review (while writing the requirement text) | In progress on `wip/input-log` |
| 2026-12-02 | The default regional profile held 32 tracks, far below the 10,000-aircraft target | Review (while sizing the capacity run) | In progress on `wip/cap-default` (from `wip/cap-10k`, e1a21c3) |
| 2026-12-02 | The proof suite ran the nightly-tier proofs on every push, because the tier field was not applied there | Review (of the proof workflow) | On `wip/proof-tier` (e693364) |
| 2026-12-02 | The controller tools, session and tracker tests left 111 mutants alive on the first train run | Mutation testing (17 shards) | In progress |
| 2026-12-02 | Terrain warning's pressure-setting lookup caches gain entries all session and never evict, so memory grows over a shift (about 25 MiB after one hour) | Real-data run (resident memory attributed by address on the 13 Nov whole-US hour) | In progress |
| 2026-12-02 | The live regional session drew no CA or LA tags and no assigned-altitude forms; only the stand-alone replay did | Review (while wiring the altitude-deviation tag) | In progress |
| 2026-12-02 | The ESASSP incorrect-identity limit was coded as 0.01% where ESASSP gives 0.1% | Review (against the source) | 753e174 |
| 2026-12-02 | The range-and-bearing and separation readouts overprinted each other | Review (rendered test frame) | On `wip/ctl-tools`, in the next train |
| 2026-12-02 | Two display safety requirements had no hazard verification reference | Trace check (CI safety tables) | 30032ed |
| 2026-12-02 | Bare float `min` and `max` and a `crate::` path outside the core in the ESASSP scorecard | Class check (CI) | 9ff7f76 |
| 2026-12-02 | A tracker checkpoint test did not check that the whole measurement ring is restored | Mutation testing (shard 25) | d9e527f |
| 2026-12-02 | The drawn session refused every frame after second 254 when two aircraft stacked exactly one block row apart | Real-data run (13 Nov whole-US hour) | 44296b2 (OA-DSP-100) |
| 2026-12-02 | Conflict alert reached its work budget at the national peak; 26 pairs alerted late or not at all | Real-data run (13 Nov whole-US hour) | b9eaedf (OA-CA-010) |
| 2026-12-02 | The tracker left one aircraft at about 1,620 m/s out of conflict alert, and restarted sparse ADS-B reporters without ever showing them | Real-data run | 20ee485 (OA-TRK-416 to 418) |
| 2026-11-20 | The terrain warning's violation time divided 0 by 0 for a descent rate that rounds to nothing | Kani proof (recorded in the code comment at the fix, `oa-msaw/src/calc.rs`) | bf98e26 |
| 2026-12-03 | The session failed, and its scope with it, when the audit record for the end of a conflict alert suppression could not be written | CI test failure on the merged fifth train, traced by hand | 0d276a7 (OA-CA-061) |
| 2026-12-03 | A pair suppression entered on the console bypassed the session input log, so a replay would not have had it | Review of the console branch against the input log | a7858f1 (OA-REG-077) |
| 2026-12-03 | A quarantine acknowledgement could not be logged when the principal registry was over 4,096 bytes, though its parser accepts 64 KiB; the input log would have stopped there | Writing tests for surviving mutants, then read in the code | f52de86 (OA-REG-078) |
| 2026-12-03 | The plot association gate allows a change of climb rate over at most 6 s while en route radar scans are 12 s apart, so a climbing aircraft can start a second track | Measurement on synthetic climbs, then read in the code | Open; a wider gate put more plots on the wrong aircraft (tracker row w2-57) |
| 2026-12-03 | The altitude filter follows a climb slowly on sparse reports: one ADS-B aircraft reporting every 5 s is wrong for about 25 s, one on 12 s radar climbing at 3,000 ft/min for 60 s | Measurement on synthetic single aircraft, traced from late conflict warnings | Open; a restart rule is on `wip/alt-response`, off by default |
| 2026-12-03 | A late report whose altitude is refused is not counted toward the altitude filter's restart, which comes one report later | Review (reading the restart rule while adding to it) | Open |
| 2026-12-03 | The SURVEILLANCE LOST notice covered the last row of a full conflict alert list at 778 and 800 pixels wide | Unit or integration test (a finder that lists every overlap in worst-case frames) | 161fd66 (OA-DSP-124) |
| 2026-12-03 | A QUIT the console could not honour ended the whole session | Review (reading every refusal message and what follows it) | 9da86a5 |
| 2026-12-03 | The data block row pitch was fixed at 14 px, so rows of larger text overlapped | Unit or integration test (the whole-session test at 17 px) | e17d59e (OA-DSP-127) |
| 2026-12-03 | A session without an audit chain accepted controller entries, and an audit record that could not be written ended the session | Review (inventory of every privileged action against its audit write) | On `wip/audit-fixes`, not landed |
| 2026-12-03 | A level bust alert left no trace of which aircraft when its data block was not drawn | Review (of the route conformance lane) | 4b33d50 (OA-DSP-118) |
| 2026-12-03 | A test that held the log's disk sync had no time limit, so a failed assertion in it hung the test run | Mutation testing (three timeouts in one shard) | 039a455 |
| 2026-12-03 | The stand-alone replay showed the age of the newest report heard, including ones the tracker refused, so an aircraft could look fresher than it was | Review (of the replay's measurement index) | 320c2c9 (OA-TRK-430) |
| 2026-12-03 | The native console waited up to 25 ms on the VT signal before each input record and presented after every one, so one key press took several passes | Review (reading the device loop for the response time measurement) | 153dd2f, ad23d98 (OA-REG-016) |
| 2026-12-03 | A range line, ring or separation tool on an aircraft that is not on the scope answered SET and drew nothing | Unit or integration test (the response time measurement's stricter check) | 97ca2ad (OA-DSP-117) |
| 2026-12-03 | A flight's beacon code came back only when its table slot was reclaimed, which happens when the table is full, against OA-FLT-048; a test asserted the wrong behaviour. No program loaded a bank yet | Review (of the code bank wiring) | c6ce49a, 00ca9d6 |
| 2026-12-03 | A flight refused a beacon code could stay without one while codes were free, until its own next operation | Review (of the code bank wiring) | 00ca9d6 |
| 2026-12-03 | A memory test took every page it had not touched to be absent, so it failed on a GitHub machine that had backed about 2,500 more; nothing was wrong in the product | Mutation testing (its unmutated baseline run, after landing) | this commit (OA-REG-070) |
| 2026-12-07 | The parallel-final monitor listed its scope markers as the alerts and then the degraded aircraft, not in increasing address, so the marker order depended on which aircraft had an alert; a test asserted neither | Whole-NAS run on real traffic (the first run of the real 17 Nov hour through the whole-NAS tool refused the frame) | 5d39c73 (OA-REG-097) |
| 2026-12-09 | The TAIS parser read `vx` and `vy` as metres per second (field names `vx_cmps`, `vy_cmps`); the real feed sends knots, so the stored values were 1.94 times too small as centimetres per second. No program read them yet | Real-data run (the same aircraft's TAIS track and ADS-B, matched by Mode S address, for the units check of tracker row w2-66) | On `wip/fresh-day`: knots, fields `vx_kt_e2`, `vy_kt_e2` (OA-STD-003, OA-STD-048) |
| 2026-12-22 | The input log stopped for the rest of a session, or held its loop for up to ten seconds, on a disk that was slow and answered every call: each flush of audit rows was counted as a second, and the twelfth to wait passed the ten seconds allowed | Read in the code, then shown by a test (GitHub run 51242798892) | 3d6f6d9 (OA-REG-078, OA-REG-115) |
| 2026-12-23 | On a disk that was slow and answered every call, a burst of audit rows cost a sync for each row and one for each flush, so 200 rows at 0.3 s a call made the console's loop 12 s late and left the close without time for the last of the log; a job of rows longer than the limit of one call was taken for a call that hangs | Open points of the row above, then measured (GitHub run 51255196189) | f003764 (OA-REG-115, OA-REG-116) |
| 2026-12-23 | A session whose close gave the input log up, with its last records not known to be on disk, wrote a manifest that named nothing incomplete and a completion marker | Read in the code; the test meant to hang the log at the close never reached a sync, and does now (GitHub run 51271368322) | f003764, 5ae546f (OA-REG-115) |
| 2026-12-23 | On a disk too slow for the input log the device session waited for room at each step, so its picture ran late and looked current: 98 s after 60 steps at 1 s a call | Measured (GitHub run 51260842971) | 8f89550 (OA-REG-115) |
| 2026-12-23 | A restart looked for one record only of those its writer had left on the entry audit chain without a logged flush, and none when the chain was not at its start and this process had not written it; it then went on from a position and a length that were not the chain's, so every later record of the session was refused | Read in the code, then shown by a test (GitHub run 51291745847, breaks `first-only`, `position-not-told`, `length-not-kept`) | 8f89550 (OA-REG-116) |
| 2026-12-23 | A session rebuilt from an old log that defers its entries could write flushes and outcomes of its own into the new log beside the old log's | Read in the code | 8f89550 (OA-REG-116) |
| 2026-12-23 | A log that had stopped in mid-session was in no line of the manifest, and the session was marked complete | Review (of what a stopped log leaves on disk), then shown by a test (GitHub run 51338187625) | 884d5cb (OA-REG-078) |
| 2026-12-23 | The replay of a log that had stopped said of an entry that took effect after the stop that it had no outcome because the session ended first, or did not name it when its flush was not in the log | Review, then shown by a test (GitHub runs 51340181165 and 51339137387) | 884d5cb (OA-REG-078, OA-REG-116) |
| 2026-12-23 | A process killed after its log had stopped left no word of the stop on the disk | Review, then shown by a test (GitHub run 51338187625) | 884d5cb (OA-REG-078) |
| 2026-12-23 | An entry settled after the log had stopped wrote lines into the evidence for records the log does not have, so a replay with the evidence check ended in an error | Unit or integration test (the entry across the stop, GitHub run 51332266001) | edcf075 (OA-REG-078) |
| 2026-12-23 | Entries the outbox had no room for were left out of the entry chain's loss count when a writer took the chain while they were being counted | Review, then shown by a test (GitHub run 51335742507, break `loss-raced`) | 884d5cb (OA-REG-116) |
| 2026-12-23 | The replay of a log that had stopped took a refusal for a command by the text of the request: of a pair suppression refused after the stop it said that no refusal was on the entry chain (or, in a session closed in order, that it took effect), of a command held behind another that it had no record there, and of two alike in one second that the one that took effect was refused | Review, then shown by tests (GitHub runs 51374571840, 51376127710, 51373480730 and 51374605966) | d67ca24 (OA-REG-116) |
| 2026-12-23 | A killed session whose recording had a cutoff a minute was said to have a log that stopped, as its chain went on for more than 12 s after the log's last record | Review, then shown by a test (GitHub run 51374620786) | d67ca24 (OA-REG-078) |
| 2026-12-23 | A restart from a log that had stopped gave the time since the log's last cutoff as the time the picture was absent, although the picture had gone on after the stop | Review | d67ca24 (OA-REG-109) |
| 2026-12-23 | `oa-audit-verify` did not list an undo that was refused behind its record | Read in the code | d67ca24 (OA-REG-116) |
| 2026-12-23 | A test of a hung input log could hang the first write of its own setup, so that the log stopped before the entry's time was up and the entry was accepted on its chain record, which the test took for a fault of the session | Unit or integration test (failed once, GitHub run 51304505797; made again on main in 51376109640) | 9a783bd (OA-REG-116) |
| 2026-12-23 | The display's report said that an `ALT`, `RTE` or `SUA` alert was presented when the block of its aircraft had found no place and no tag was drawn | Review (by the builder of the alert blocks, confirmed by its reviewer), then shown by a test | d4ef3d4 (OA-DIF-015) |
| 2026-12-23 | The display's report said that an `ALT`, `RTE` or `SUA` alert was not drawn when the aircraft was a symbol with no block and the tag stood beside it | Review (the same), then shown by a test | d4ef3d4 (OA-DIF-015) |
| 2026-12-23 | A mode C intruder pair a controller had suppressed was in the conflict list with no connector and without the word `SUPPRESSED` | Unit or integration test (the list's tests, written against the code that draws it) | 606c865 (OA-DSP-091) |
| 2026-12-23 | The display's report ranked the terrain alerts whose marker is off the map first, which the list does not, so an alert with no row and no marker was reported presented | Read in the code, then shown by a test | 606c865 (OA-DIF-015) |
| 2026-12-24 | A frame with more than 1,024 required alerts and statuses made a display report that could not be written, and the console ended its update with `report_items_truncated`; more than 1,024 sounding events did the same | Scale run (10,000 aircraft round one terminal), then shown by a test through the console (GitHub run 51512753936) | 6558f6f (OA-DIF-053) |
| 2026-12-24 | The console ended its update when the text file of the frame, written beside the picture, passed 512 KiB, which any large picture does | Unit or integration test (the test of the row above, once that was mended, GitHub run 51516174967) | cb1323d (OA-DIF-053) |
| 2026-12-24 | An engine that had made no long report itself, as in a replay or with a display on the stream only, refused a report of 673 to 1,024 items as one that did not match its frame | Read in the code, then shown by a test | 6558f6f (OA-DIF-053) |
| 2026-12-26 | An altitude or handoff entry whose record reached the disk only after the next cutoff was refused by the flight data as older than the newest report, and its controller was never told: the entry stood as recording | Unit or integration test (failed four times since 25 Dec and was put down to a slow disk; made again on a busy disk, 138 of 140, GitHub run 51936703289) | this change (OA-REG-116) |
